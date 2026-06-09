//! The editor: holds the document, view, undo stack and config, and drives all
//! canvas rendering and pointer/keyboard interaction each frame.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::{
    Color32, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use uuid::Uuid;

use crate::command::Command;
use crate::command::UndoStack;
use crate::config::{Action, Config, Theme};
use crate::document::{
    ArrowItem, Camera, Document, ImageBlob, ImageMeta, Item, ItemKind, TextItem,
};
use crate::io::{self, Pasted};

const HANDLE_SIZE: f32 = 9.0;
const MIN_ITEM_SIZE: f32 = 16.0;
/// Shortest arrow (in canvas units) that a draw-drag will commit; shorter drags
/// are treated as a stray click and discarded.
const MIN_ARROW_LEN: f32 = 6.0;

/// The active canvas tool. `Select` is the default pointer (select/move/resize);
/// `Arrow` turns a primary drag into a freshly drawn arrow.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Arrow,
}

/// Which end of an arrow a re-point drag is grabbing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArrowEnd {
    Start,
    End,
}

/// (start, end) endpoint snapshot of an arrow, in canvas coords.
type ArrowGeom = ([f32; 2], [f32; 2]);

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

/// Per-item rect snapshot taken at the start of a drag, so a whole group gesture
/// collapses into a single undo step.
type RectStart = (Uuid, [f32; 4]);

enum Drag {
    None,
    Panning,
    /// Moving every selected item by the same delta. Rect items and arrows are
    /// snapshotted separately so the gesture can record the right undo command
    /// for each (a `Transform` rect vs. a `SetArrow` endpoint move).
    Moving { rects: Vec<RectStart>, arrows: Vec<(Uuid, ArrowGeom)> },
    /// Resizing the selection by scaling every item about the group bounds.
    Resizing { handle: Handle, group: Rect, start: Vec<RectStart> },
    /// Alt-drag rubber-band box selection (screen space). `additive` keeps the
    /// prior selection (Shift held) instead of replacing it.
    BoxSelect { origin: Pos2, current: Pos2, additive: bool },
    /// Drawing a brand-new arrow with the Arrow tool (canvas-space endpoints).
    DrawingArrow { start: Pos2, current: Pos2 },
    /// Re-pointing one end of an existing arrow. `before` is its geometry at the
    /// start of the gesture, captured for a single undo step.
    RepointArrow { id: Uuid, end: ArrowEnd, before: ArrowGeom },
}

struct EditState {
    id: Uuid,
    buffer: String,
    original: String,
    /// True until the inline editor has grabbed keyboard focus once. We only
    /// force focus on the first frame so that interacting with the floating
    /// text-style popup doesn't yank focus back from its widgets.
    fresh: bool,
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

    /// Selected item ids in click order; the last is the "primary" used for
    /// single-item operations (copy/export/text style).
    pub selection: Vec<Uuid>,
    /// Active canvas tool (pointer vs. arrow-drawing).
    pub tool: Tool,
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
    /// Same idea for an arrow's (color, thickness) while dragging the style popup.
    arrow_style_anchor: Option<(Uuid, ([u8; 4], f32))>,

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
            selection: Vec::new(),
            tool: Tool::Select,
            drag: Drag::None,
            editing: None,
            textures: HashMap::new(),
            canvas_rect: Rect::NOTHING,
            current_path: None,
            dirty: false,
            settings_open: false,
            rebinding: None,
            style_anchor: None,
            arrow_style_anchor: None,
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
        self.select_only(id);
        self.mark_dirty();
    }

    fn add_text(&mut self, at: Pos2) {
        let text = TextItem::default();
        // The box shrink-to-fits its content (see draw_canvas); start it at the
        // size of an empty box so it appears centered on the click, then grows
        // as the user types.
        let (w, h) = (text.font_size * 0.6, text.font_size);
        let id = Uuid::new_v4();
        let item = Item {
            id,
            x: at.x - w / 2.0,
            y: at.y - h / 2.0,
            w,
            h,
            kind: ItemKind::Text(text),
        };
        let index = self.doc.items.len();
        self.undo.execute(&mut self.doc, Command::Add { index, item, blob: None });
        self.select_only(id);
        self.editing =
            Some(EditState { id, buffer: String::new(), original: String::new(), fresh: true });
        self.mark_dirty();
    }

    /// Add a freshly drawn arrow spanning two canvas-space points and select it.
    fn add_arrow(&mut self, start: Pos2, end: Pos2) {
        let arrow = ArrowItem {
            start: [start.x, start.y],
            end: [end.x, end.y],
            ..Default::default()
        };
        let bounds = arrow.bounds();
        let id = Uuid::new_v4();
        let item = Item {
            id,
            x: bounds.min.x,
            y: bounds.min.y,
            w: bounds.width(),
            h: bounds.height(),
            kind: ItemKind::Arrow(arrow),
        };
        let index = self.doc.items.len();
        self.undo.execute(&mut self.doc, Command::Add { index, item, blob: None });
        self.select_only(id);
        self.mark_dirty();
    }

    /// Keep an arrow's bounding rect in sync with its endpoints (used for
    /// culling and box-select, which read `Item::rect`).
    fn sync_arrow_bounds(&mut self) {
        for item in &mut self.doc.items {
            if let ItemKind::Arrow(a) = &item.kind {
                let b = a.bounds();
                item.x = b.min.x;
                item.y = b.min.y;
                item.w = b.width();
                item.h = b.height();
            }
        }
    }

    // ---- selection model -------------------------------------------------

    /// The "primary" selected item (most recently clicked), used for single-item
    /// operations like copy, export, and text styling.
    fn primary(&self) -> Option<Uuid> {
        self.selection.last().copied()
    }

    fn is_selected(&self, id: Uuid) -> bool {
        self.selection.contains(&id)
    }

    fn select_only(&mut self, id: Uuid) {
        self.selection.clear();
        self.selection.push(id);
    }

    fn add_to_selection(&mut self, id: Uuid) {
        if !self.is_selected(id) {
            self.selection.push(id);
        }
    }

    fn remove_from_selection(&mut self, id: Uuid) {
        self.selection.retain(|s| *s != id);
    }

    /// Selected ids in current draw order (back-to-front), filtering out any that
    /// no longer exist.
    fn ordered_selection(&self) -> Vec<Uuid> {
        self.doc.items.iter().map(|i| i.id).filter(|id| self.is_selected(*id)).collect()
    }

    fn selection_has_image(&self) -> bool {
        self.selection.iter().any(|id| self.doc.item(*id).is_some_and(|i| i.is_image()))
    }

    /// Selection only gets resize handles when it contains an image; text boxes
    /// shrink-to-fit their content, so scaling them has no lasting effect.
    fn resizable(&self) -> bool {
        self.selection_has_image()
    }

    /// Union of every selected item's rect, in canvas space.
    fn selection_bounds(&self) -> Option<Rect> {
        let mut items = self.selection.iter().filter_map(|id| self.doc.item(*id));
        let mut bounds = items.next()?.rect();
        for item in items {
            bounds = bounds.union(item.rect());
        }
        Some(bounds)
    }

    pub fn delete_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        // Remove from the highest index down so earlier removals don't shift the
        // indices of items still to be removed.
        let mut targets: Vec<(usize, Uuid)> = self
            .selection
            .iter()
            .filter_map(|id| self.doc.index_of(*id).map(|i| (i, *id)))
            .collect();
        targets.sort_by_key(|(i, _)| std::cmp::Reverse(*i));
        let cmds: Vec<Command> = targets
            .into_iter()
            .map(|(index, id)| {
                let item = self.doc.items[index].clone();
                let blob = self.doc.blobs.get(&id).cloned();
                Command::Remove { index, item, blob }
            })
            .collect();
        if cmds.is_empty() {
            return;
        }
        self.undo.execute(&mut self.doc, batch(cmds));
        self.selection.clear();
        self.editing = None;
        self.mark_dirty();
    }

    /// Raise the selected items to the top of the draw order (in front of all
    /// other items), preserving their relative order.
    pub fn bring_to_front(&mut self) {
        self.reorder_selection(true);
    }

    /// Lower the selected items to the bottom of the draw order (behind all
    /// other items), preserving their relative order.
    pub fn send_to_back(&mut self) {
        self.reorder_selection(false);
    }

    fn reorder_selection(&mut self, to_front: bool) {
        if self.selection.is_empty() {
            return;
        }
        let before: Vec<Uuid> = self.doc.items.iter().map(|i| i.id).collect();
        let selected = self.ordered_selection();
        let rest: Vec<Uuid> = before.iter().copied().filter(|id| !self.is_selected(*id)).collect();
        let after: Vec<Uuid> = if to_front {
            rest.into_iter().chain(selected).collect()
        } else {
            selected.into_iter().chain(rest).collect()
        };
        if before == after {
            return;
        }
        self.undo.execute(&mut self.doc, Command::SetOrder { before, after });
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
        let Some(id) = self.primary() else { return };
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
            ItemKind::Arrow(_) => {
                self.status = Some("Arrows can't be copied to the clipboard".into());
            }
        }
    }

    fn cut_selection(&mut self) {
        self.copy_selection();
        self.delete_selection();
    }

    pub fn export_selected_image(&mut self) {
        let Some(id) = self.primary() else { return };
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
        self.selection.clear();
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
                    self.selection.clear();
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
            Action::ArrowTool => self.toggle_arrow_tool(),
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
                self.selection = self.doc.items.iter().map(|i| i.id).collect();
            }
            Action::Deselect => {
                self.commit_edit();
                // Escape first drops back to the pointer tool; only once we're in
                // Select does it clear the selection.
                if self.tool != Tool::Select {
                    self.tool = Tool::Select;
                } else {
                    self.selection.clear();
                }
            }
        }
    }

    /// Flip between the pointer and arrow-drawing tools.
    pub fn toggle_arrow_tool(&mut self) {
        self.tool = match self.tool {
            Tool::Arrow => Tool::Select,
            Tool::Select => Tool::Arrow,
        };
        self.status = Some(match self.tool {
            Tool::Arrow => "Arrow tool: drag to draw".into(),
            Tool::Select => "Select tool".into(),
        });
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
        self.sync_arrow_bounds();
        self.poll_fetches(&ctx);

        crate::ui::menu_bar(self, ui);
        crate::ui::status_bar(self, ui);
        crate::ui::settings_window(self, &ctx);

        let style = ctx.global_style();
        egui::CentralPanel::default()
            .frame(egui::Frame::canvas(&style))
            .show_inside(ui, |ui| {
                let size = ui.available_size();
                let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
                self.canvas_rect = rect;
                self.canvas_interaction(ui, rect, &response);
                self.draw_canvas(ui, rect);
                // Right-click menu for images lives on the canvas response.
                crate::ui::canvas_context_menu(self, &response);
            });

        // Floating style controls that hover next to a text box while editing.
        crate::ui::text_style_popup(self, &ctx);
        // …and next to a selected arrow.
        crate::ui::arrow_style_popup(self, &ctx);
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        match self.config.theme {
            Theme::Light => ctx.set_visuals(egui::Visuals::light()),
            Theme::Dark => ctx.set_visuals(egui::Visuals::dark()),
        }
    }

    // ---- interaction -----------------------------------------------------

    fn handle_under(&self, screen: Pos2) -> Option<Handle> {
        if !self.resizable() {
            return None;
        }
        let r = self.camera.rect_to_screen(self.selection_bounds()?);
        Handle::ALL.into_iter().find(|h| {
            Rect::from_center_size(h.pos(r), Vec2::splat(HANDLE_SIZE * 2.0)).contains(screen)
        })
    }

    /// Top-most item under a screen point. Arrows pick by distance to their drawn
    /// segment (so the thin line is grabbable without its whole bounding box
    /// stealing clicks); everything else picks by rect.
    fn hit_test(&self, screen: Pos2) -> Option<Uuid> {
        for item in self.doc.items.iter().rev() {
            match &item.kind {
                ItemKind::Arrow(a) => {
                    let p0 = self.camera.canvas_to_screen(a.a());
                    let p1 = self.camera.canvas_to_screen(a.b());
                    let tol = (a.thickness * self.camera.zoom * 0.5).max(HANDLE_SIZE * 0.5);
                    if dist_point_segment(screen, p0, p1) <= tol {
                        return Some(item.id);
                    }
                }
                _ => {
                    if item.rect().contains(self.camera.screen_to_canvas(screen)) {
                        return Some(item.id);
                    }
                }
            }
        }
        None
    }

    /// If a screen point is over an endpoint handle of a selected arrow, return
    /// which arrow and which end — so a drag re-points it instead of moving it.
    fn arrow_handle_under(&self, screen: Pos2) -> Option<(Uuid, ArrowEnd)> {
        let r = HANDLE_SIZE; // generous half-extent for easy grabbing
        for id in self.selection.iter().rev() {
            let Some(item) = self.doc.item(*id) else { continue };
            let ItemKind::Arrow(a) = &item.kind else { continue };
            for (pt, end) in [(a.a(), ArrowEnd::Start), (a.b(), ArrowEnd::End)] {
                let s = self.camera.canvas_to_screen(pt);
                if Rect::from_center_size(s, Vec2::splat(r * 2.0)).contains(screen) {
                    return Some((*id, end));
                }
            }
        }
        None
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
                let mods = response.ctx.input(|i| i.modifiers);
                if self.tool == Tool::Arrow {
                    // The arrow tool turns any primary drag into a new arrow.
                    self.commit_edit();
                    let c = self.camera.screen_to_canvas(p);
                    self.drag = Drag::DrawingArrow { start: c, current: c };
                } else if mods.alt {
                    // Alt-drag rubber-bands a box selection; Shift extends.
                    self.drag = Drag::BoxSelect { origin: p, current: p, additive: mods.shift };
                } else if let Some((id, end)) = self.arrow_handle_under(p) {
                    // Grabbing an endpoint handle re-points that end of the arrow.
                    let before = self.arrow_geom(id).unwrap_or_default();
                    self.drag = Drag::RepointArrow { id, end, before };
                } else if let Some(handle) = self.handle_under(p) {
                    self.drag = Drag::Resizing {
                        handle,
                        group: self.selection_bounds().unwrap_or(Rect::NOTHING),
                        start: self.rect_snapshot(),
                    };
                } else {
                    match self.hit_test(p) {
                        Some(id) => {
                            if self.editing.as_ref().is_some_and(|e| e.id != id) {
                                self.commit_edit();
                            }
                            // Dragging an unselected item selects just it; dragging
                            // one already in the selection moves the whole group.
                            if !self.is_selected(id) {
                                self.select_only(id);
                            }
                            self.drag = Drag::Moving {
                                rects: self.rect_snapshot(),
                                arrows: self.arrow_snapshot(),
                            };
                        }
                        None => {
                            // Keep the selection when a modifier is held, so
                            // panning past empty canvas doesn't wipe a group.
                            if !mods.shift && !mods.command {
                                self.selection.clear();
                                self.commit_edit();
                            }
                            self.drag = Drag::Panning;
                        }
                    }
                }
            }
        }

        if response.dragged_by(egui::PointerButton::Primary) {
            let delta = response.drag_delta();
            let pointer = response.interact_pointer_pos();
            let shift = response.ctx.input(|i| i.modifiers.shift);
            match &self.drag {
                Drag::Panning => self.camera.offset += delta,
                Drag::Moving { .. } => {
                    let world_delta = delta / self.camera.zoom;
                    for id in self.selection.clone() {
                        if let Some(item) = self.doc.item_mut(id) {
                            item.x += world_delta.x;
                            item.y += world_delta.y;
                            // Arrows carry their geometry in their endpoints, so
                            // translate those too (the rect above is just a cache).
                            if let ItemKind::Arrow(a) = &mut item.kind {
                                a.start[0] += world_delta.x;
                                a.start[1] += world_delta.y;
                                a.end[0] += world_delta.x;
                                a.end[1] += world_delta.y;
                            }
                        }
                    }
                }
                Drag::Resizing { handle, group, start } => {
                    let (handle, group, start) = (*handle, *group, start.clone());
                    if let Some(p) = pointer {
                        let c = self.camera.screen_to_canvas(p);
                        self.apply_group_resize(handle, group, &start, c, shift);
                    }
                }
                Drag::BoxSelect { .. } => {
                    if let (Some(p), Drag::BoxSelect { current, .. }) = (pointer, &mut self.drag) {
                        *current = p;
                    }
                }
                Drag::DrawingArrow { start, .. } => {
                    let start = *start;
                    if let Some(p) = pointer {
                        let mut c = self.camera.screen_to_canvas(p);
                        if shift {
                            c = snap_to_45(start, c);
                        }
                        if let Drag::DrawingArrow { current, .. } = &mut self.drag {
                            *current = c;
                        }
                    }
                }
                Drag::RepointArrow { id, end, .. } => {
                    let (id, end) = (*id, *end);
                    if let Some(p) = pointer {
                        let c = self.camera.screen_to_canvas(p);
                        self.set_arrow_end(id, end, c, shift);
                    }
                }
                Drag::None => {}
            }
        }

        if response.drag_stopped() {
            match std::mem::replace(&mut self.drag, Drag::None) {
                Drag::Moving { rects, arrows } => {
                    // Collapse the whole gesture into one undo step covering every
                    // rect item and arrow that actually moved.
                    let mut cmds = self.rect_transforms(rects);
                    cmds.extend(self.arrow_moves(arrows));
                    if !cmds.is_empty() {
                        self.undo.record(batch(cmds));
                        self.mark_dirty();
                    }
                }
                Drag::Resizing { start, .. } => {
                    let cmds = self.rect_transforms(start);
                    if !cmds.is_empty() {
                        self.undo.record(batch(cmds));
                        self.mark_dirty();
                    }
                }
                Drag::BoxSelect { origin, current, additive } => {
                    self.apply_box_select(origin, current, additive);
                }
                Drag::DrawingArrow { start, current } => {
                    // Discard a stray click that didn't travel far enough to be an arrow.
                    if (current - start).length() >= MIN_ARROW_LEN {
                        self.add_arrow(start, current);
                    }
                    // Stay in the Arrow tool so several arrows can be drawn in a row.
                }
                Drag::RepointArrow { id, before, .. } => {
                    if let Some(after) = self.arrow_geom(id) {
                        if after != before {
                            self.undo.record(Command::SetArrow { id, before, after });
                            self.mark_dirty();
                        }
                    }
                }
                Drag::Panning | Drag::None => {}
            }
        }

        // A plain click (no drag) selects the item under the cursor. Shift-click
        // adds to the selection, Ctrl/Cmd-click removes from it, and a plain click
        // on empty canvas clears it.
        if response.clicked() && self.tool == Tool::Select {
            if let Some(p) = response.interact_pointer_pos() {
                if self.handle_under(p).is_none() {
                    let mods = response.ctx.input(|i| i.modifiers);
                    match self.hit_test(p) {
                        Some(id) => {
                            if self.editing.as_ref().is_some_and(|e| e.id != id) {
                                self.commit_edit();
                            }
                            if mods.command {
                                self.remove_from_selection(id);
                            } else if mods.shift {
                                self.add_to_selection(id);
                            } else {
                                self.select_only(id);
                            }
                        }
                        None => {
                            // Keep the selection when a modifier is held so an
                            // accidental empty click doesn't wipe a built-up group.
                            if !mods.shift && !mods.command {
                                self.selection.clear();
                                self.commit_edit();
                            }
                        }
                    }
                }
            }
        }

        // Right-click selects the item under the cursor so the canvas context menu
        // acts on the right target. Right-clicking an item already in a multi
        // selection keeps the group, so the menu can act on all of them.
        if response.secondary_clicked() {
            if let Some(p) = response.interact_pointer_pos() {
                let hit = self.hit_test(p);
                if hit != self.editing.as_ref().map(|e| e.id) {
                    self.commit_edit();
                }
                match hit {
                    Some(id) if !self.is_selected(id) => self.select_only(id),
                    Some(_) => {}
                    None => self.selection.clear(),
                }
            }
        }

        // Double-click a text item to edit it.
        if response.double_clicked() && self.tool == Tool::Select {
            if let Some(p) = response.interact_pointer_pos() {
                if let Some(id) = self.hit_test(p) {
                    let already = self.editing.as_ref().is_some_and(|e| e.id == id);
                    let text = match self.doc.item(id) {
                        Some(item) => match &item.kind {
                            ItemKind::Text(t) => Some(t.text.clone()),
                            _ => None,
                        },
                        None => None,
                    };
                    if let (false, Some(text)) = (already, text) {
                        self.commit_edit();
                        self.select_only(id);
                        self.editing = Some(EditState {
                            id,
                            buffer: text.clone(),
                            original: text,
                            fresh: true,
                        });
                    }
                }
            }
        }

        let _ = rect;
    }

    /// Snapshot every selected rect item's rect at the start of a drag. Arrows are
    /// excluded — their move is captured by `arrow_snapshot` instead.
    fn rect_snapshot(&self) -> Vec<RectStart> {
        self.selection
            .iter()
            .filter_map(|id| self.doc.item(*id))
            .filter(|i| !i.is_arrow())
            .map(|i| (i.id, [i.x, i.y, i.w, i.h]))
            .collect()
    }

    /// Snapshot every selected arrow's endpoints at the start of a drag.
    fn arrow_snapshot(&self) -> Vec<(Uuid, ArrowGeom)> {
        self.selection.iter().filter_map(|id| self.arrow_geom(*id).map(|g| (*id, g))).collect()
    }

    /// Current (start, end) endpoints of an arrow, if `id` is an arrow.
    fn arrow_geom(&self, id: Uuid) -> Option<ArrowGeom> {
        match &self.doc.item(id)?.kind {
            ItemKind::Arrow(a) => Some((a.start, a.end)),
            _ => None,
        }
    }

    /// Re-point one end of an arrow to a canvas point. With `lock_angle`, snap to
    /// 45° increments about the opposite (fixed) endpoint.
    fn set_arrow_end(&mut self, id: Uuid, end: ArrowEnd, mut c: Pos2, lock_angle: bool) {
        let Some(item) = self.doc.item_mut(id) else { return };
        let ItemKind::Arrow(a) = &mut item.kind else { return };
        if lock_angle {
            let anchor = match end {
                ArrowEnd::Start => a.b(),
                ArrowEnd::End => a.a(),
            };
            c = snap_to_45(anchor, c);
        }
        match end {
            ArrowEnd::Start => a.start = [c.x, c.y],
            ArrowEnd::End => a.end = [c.x, c.y],
        }
    }

    /// Build `Transform` commands for the rect items that actually moved/resized.
    fn rect_transforms(&self, start: Vec<RectStart>) -> Vec<Command> {
        start
            .into_iter()
            .filter_map(|(id, before)| {
                let item = self.doc.item(id)?;
                let after = [item.x, item.y, item.w, item.h];
                (after != before).then_some(Command::Transform { id, before, after })
            })
            .collect()
    }

    /// Build `SetArrow` commands for the arrows that actually moved.
    fn arrow_moves(&self, start: Vec<(Uuid, ArrowGeom)>) -> Vec<Command> {
        start
            .into_iter()
            .filter_map(|(id, before)| {
                let after = self.arrow_geom(id)?;
                (after != before).then_some(Command::SetArrow { id, before, after })
            })
            .collect()
    }

    /// Scale every selected item about the group's bounding box. `group` and
    /// `start` are the bounds and per-item rects captured when the drag began;
    /// `cursor` is the live pointer in canvas space.
    fn apply_group_resize(
        &mut self,
        handle: Handle,
        group: Rect,
        start: &[RectStart],
        cursor: Pos2,
        lock_aspect: bool,
    ) {
        let (gw, gh) = (group.width(), group.height());
        // The opposite edge/corner stays put; everything scales away from it.
        let anchor_x = if handle.has_west() { group.max.x } else { group.min.x };
        let anchor_y = if handle.has_north() { group.max.y } else { group.min.y };

        // Per-axis scale, derived from the distance between the anchor and cursor.
        // Axes the handle doesn't touch keep a scale of 1 (no movement).
        let mut sx = 1.0;
        let mut sy = 1.0;
        if gw > 0.0 {
            if handle.has_west() {
                sx = (anchor_x - cursor.x).max(MIN_ITEM_SIZE) / gw;
            } else if handle.has_east() {
                sx = (cursor.x - anchor_x).max(MIN_ITEM_SIZE) / gw;
            }
        }
        if gh > 0.0 {
            if handle.has_north() {
                sy = (anchor_y - cursor.y).max(MIN_ITEM_SIZE) / gh;
            } else if handle.has_south() {
                sy = (cursor.y - anchor_y).max(MIN_ITEM_SIZE) / gh;
            }
        }

        // Lock aspect on corner handles for images (default) or when Shift held,
        // driving both axes from the larger scale so it feels natural.
        if handle.is_corner() && (self.selection_has_image() ^ lock_aspect) {
            let s = sx.max(sy);
            sx = s;
            sy = s;
        }

        for (id, r) in start {
            let nx = anchor_x + (r[0] - anchor_x) * sx;
            let ny = anchor_y + (r[1] - anchor_y) * sy;
            let nw = (r[2] * sx).max(1.0);
            let nh = (r[3] * sy).max(1.0);
            if let Some(item) = self.doc.item_mut(*id) {
                item.x = nx;
                item.y = ny;
                item.w = nw;
                item.h = nh;
            }
        }
    }

    /// Finalize a rubber-band selection: pick every item whose rect intersects the
    /// dragged box. Replaces the selection unless `additive` (Shift) was held.
    fn apply_box_select(&mut self, origin: Pos2, current: Pos2, additive: bool) {
        let box_canvas = Rect::from_two_pos(
            self.camera.screen_to_canvas(origin),
            self.camera.screen_to_canvas(current),
        );
        if !additive {
            self.selection.clear();
        }
        let hits: Vec<Uuid> = self
            .doc
            .items
            .iter()
            .filter(|i| i.rect().intersects(box_canvas))
            .map(|i| i.id)
            .collect();
        for id in hits {
            self.add_to_selection(id);
        }
        self.commit_edit();
    }

    // ---- drawing ---------------------------------------------------------

    fn draw_canvas(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        let zoom = self.camera.zoom;

        // Snapshot what we need so we can also add interactive widgets afterwards.
        let mut editing_overlay: Option<(Uuid, Rect, FontId, Color32)> = None;

        // Shrink-to-fit: size every text box to its (live) content before drawing,
        // so the box always hugs the actual stylized text — including mid-edit.
        let mut text_sizes: Vec<(Uuid, f32, f32)> = Vec::new();
        for item in &self.doc.items {
            let ItemKind::Text(t) = &item.kind else { continue };
            let content = match self.editing.as_ref() {
                Some(e) if e.id == item.id => e.buffer.clone(),
                _ => t.text.clone(),
            };
            // Measure in canvas space (unzoomed font); the galley breaks at '\n'
            // only, so the box width tracks the longest line.
            let galley =
                painter.layout_no_wrap(content, FontId::proportional(t.font_size), Color32::WHITE);
            let size = galley.size();
            // A little horizontal slack keeps the edit cursor from clipping or
            // wrapping at the right edge; keep empty boxes visible and clickable.
            let w = (size.x + t.font_size * 0.3).max(t.font_size * 0.6);
            let h = size.y.max(t.font_size);
            text_sizes.push((item.id, w, h));
        }
        for (id, w, h) in text_sizes {
            if let Some(item) = self.doc.item_mut(id) {
                item.w = w;
                item.h = h;
            }
        }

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
                    let color = Color32::from_rgba_unmultiplied(
                        t.color[0], t.color[1], t.color[2], t.color[3],
                    );
                    let font = FontId::proportional(t.font_size * zoom);
                    let editing_this = self.editing.as_ref().is_some_and(|e| e.id == item.id);
                    if editing_this {
                        editing_overlay = Some((item.id, screen, font, color));
                    } else {
                        let galley = painter.layout_no_wrap(t.text.clone(), font, color);
                        painter.galley(screen.min, galley, color);
                    }
                }
                ItemKind::Arrow(a) => {
                    let p0 = self.camera.canvas_to_screen(a.a());
                    let p1 = self.camera.canvas_to_screen(a.b());
                    let color =
                        Color32::from_rgba_unmultiplied(a.color[0], a.color[1], a.color[2], a.color[3]);
                    draw_arrow(&painter, p0, p1, (a.thickness * zoom).max(0.5), color);
                }
            }
        }

        // Selection outline around every selected rect item. Arrows show endpoint
        // handles instead (drawn below), so their bounding box isn't outlined.
        let accent = ui.visuals().selection.bg_fill;
        for id in &self.selection {
            if let Some(item) = self.doc.item(*id) {
                if item.is_arrow() {
                    continue;
                }
                let screen = self.camera.rect_to_screen(item.rect());
                painter.rect_stroke(
                    screen,
                    0.0,
                    Stroke::new(1.5, accent),
                    egui::StrokeKind::Outside,
                );
            }
        }

        // Endpoint handles for selected arrows, so either end can be re-pointed.
        for id in &self.selection {
            let Some(item) = self.doc.item(*id) else { continue };
            let ItemKind::Arrow(a) = &item.kind else { continue };
            for pt in [a.a(), a.b()] {
                let s = self.camera.canvas_to_screen(pt);
                let hr = Rect::from_center_size(s, Vec2::splat(HANDLE_SIZE));
                painter.rect_filled(hr, 1.0, accent);
                painter.rect_stroke(
                    hr,
                    1.0,
                    Stroke::new(1.0, Color32::WHITE),
                    egui::StrokeKind::Outside,
                );
            }
        }

        // Resize handles on the group bounding box (only when an image is selected;
        // text boxes auto-size to their content, so they get no handles).
        if self.resizable() {
            if let Some(bounds) = self.selection_bounds() {
                let screen = self.camera.rect_to_screen(bounds);
                // A faint frame distinguishes the group box from individual items.
                if self.selection.len() > 1 {
                    painter.rect_stroke(
                        screen,
                        0.0,
                        Stroke::new(1.0, accent.gamma_multiply(0.6)),
                        egui::StrokeKind::Outside,
                    );
                }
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

        // Rubber-band rectangle while alt-dragging a box selection.
        if let Drag::BoxSelect { origin, current, .. } = &self.drag {
            let r = Rect::from_two_pos(*origin, *current);
            painter.rect_filled(r, 0.0, accent.gamma_multiply(0.1));
            painter.rect_stroke(r, 0.0, Stroke::new(1.0, accent), egui::StrokeKind::Inside);
        }

        // Live preview of an arrow being drawn with the Arrow tool.
        if let Drag::DrawingArrow { start, current } = &self.drag {
            let p0 = self.camera.canvas_to_screen(*start);
            let p1 = self.camera.canvas_to_screen(*current);
            let preview = ArrowItem::default();
            let color = Color32::from_rgba_unmultiplied(
                preview.color[0], preview.color[1], preview.color[2], preview.color[3],
            );
            draw_arrow(&painter, p0, p1, (preview.thickness * zoom).max(0.5), color);
        }

        // Inline text editor overlaid on the item being edited.
        if let Some((id, screen, font, color)) = editing_overlay {
            if let Some(edit) = &mut self.editing {
                let resp = ui.put(
                    screen,
                    egui::TextEdit::multiline(&mut edit.buffer)
                        // Stable id so keyboard focus survives across frames even
                        // when the box moves or resizes mid-edit.
                        .id(egui::Id::new(("inline_text_edit", id)))
                        .desired_width(screen.width())
                        .font(font)
                        .text_color(color)
                        // Transparent frame + no margin so the live text lines up
                        // with the rendered galley and our painted background shows.
                        .frame(egui::Frame::NONE)
                        .margin(egui::Margin::ZERO),
                );
                // Only force focus once; afterwards focus follows the user so they
                // can click into the floating style popup without ending the edit.
                if edit.fresh {
                    resp.request_focus();
                    edit.fresh = false;
                }
            }
        }
    }

    // ---- selection / text-style helpers (used by the chrome in ui.rs) ----

    pub fn selected_item_kind(&self) -> Option<&ItemKind> {
        self.primary().and_then(|id| self.doc.item(id)).map(|i| &i.kind)
    }

    /// Screen rect of the text box currently being edited, for anchoring the
    /// floating style popup. `None` when not editing a text item.
    pub fn editing_text_screen_rect(&self) -> Option<Rect> {
        let id = self.editing.as_ref()?.id;
        let item = self.doc.item(id)?;
        matches!(item.kind, ItemKind::Text(_))
            .then(|| self.camera.rect_to_screen(item.rect()))
    }

    /// Current style of the selected text item, if any.
    pub fn selected_text_style(&self) -> Option<TextStyle> {
        let id = self.primary()?;
        match &self.doc.item(id)?.kind {
            ItemKind::Text(t) => Some((t.font_size, t.color, t.background)),
            _ => None,
        }
    }

    /// Apply a style change live, anchoring the pre-edit value for a coalesced
    /// undo step.
    pub fn set_selected_text_style(&mut self, style: TextStyle) {
        let Some(id) = self.primary() else { return };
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

    // ---- arrow-style helpers (used by the chrome in ui.rs) ---------------

    /// Screen position to anchor the arrow style popup (the arrow's mid-point).
    pub fn selected_arrow_anchor(&self) -> Option<Pos2> {
        let id = self.primary()?;
        match &self.doc.item(id)?.kind {
            ItemKind::Arrow(a) => {
                let mid = a.bounds().center();
                Some(self.camera.canvas_to_screen(Pos2::new(mid.x, a.bounds().max.y)))
            }
            _ => None,
        }
    }

    /// Current (color, thickness) of the selected arrow, if any.
    pub fn selected_arrow_style(&self) -> Option<([u8; 4], f32)> {
        let id = self.primary()?;
        match &self.doc.item(id)?.kind {
            ItemKind::Arrow(a) => Some((a.color, a.thickness)),
            _ => None,
        }
    }

    /// Apply an arrow style change live, anchoring the pre-edit value so a
    /// continuous drag in the popup collapses into a single undo step.
    pub fn set_selected_arrow_style(&mut self, color: [u8; 4], thickness: f32) {
        let Some(id) = self.primary() else { return };
        let Some(item) = self.doc.item_mut(id) else { return };
        let ItemKind::Arrow(a) = &mut item.kind else { return };
        if (a.color, a.thickness) == (color, thickness) {
            return;
        }
        if self.arrow_style_anchor.is_none() {
            self.arrow_style_anchor = Some((id, (a.color, a.thickness)));
        }
        a.color = color;
        a.thickness = thickness;
        self.dirty = true;
    }

    /// Once the pointer is released, fold the live arrow-style edits into one command.
    pub fn commit_arrow_style_if_idle(&mut self, ctx: &egui::Context) {
        let Some((id, before)) = self.arrow_style_anchor else { return };
        if ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        self.arrow_style_anchor = None;
        let after = match self.doc.item(id) {
            Some(item) => match &item.kind {
                ItemKind::Arrow(a) => (a.color, a.thickness),
                _ => return,
            },
            None => return,
        };
        if before != after {
            self.undo.record(Command::SetArrowStyle { id, before, after });
        }
    }
}

/// Wrap several commands as one undo step, unwrapping the single-command case so
/// a lone move/resize/delete stays a plain `Command` (and existing behavior is
/// unchanged). `cmds` must be non-empty.
fn batch(mut cmds: Vec<Command>) -> Command {
    if cmds.len() == 1 { cmds.pop().unwrap() } else { Command::Batch(cmds) }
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

/// Snap `p` onto the nearest 45° ray from `anchor`, preserving its distance.
fn snap_to_45(anchor: Pos2, p: Pos2) -> Pos2 {
    let v = p - anchor;
    let len = v.length();
    if len < f32::EPSILON {
        return p;
    }
    let step = std::f32::consts::FRAC_PI_4;
    let angle = (v.y.atan2(v.x) / step).round() * step;
    anchor + Vec2::angled(angle) * len
}

/// Shortest distance from point `p` to the segment `a`–`b` (all screen space).
fn dist_point_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq < f32::EPSILON {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Draw an arrow shaft `a`→`b` with a filled triangular head at `b`.
/// `width` and the head are already in screen pixels.
fn draw_arrow(painter: &egui::Painter, a: Pos2, b: Pos2, width: f32, color: Color32) {
    let dir = b - a;
    let len = dir.length();
    let stroke = Stroke::new(width, color);
    if len < f32::EPSILON {
        // Degenerate arrow (start == end): draw a dot so it's still visible/selectable.
        painter.circle_filled(a, width.max(1.0), color);
        return;
    }
    let unit = dir / len;
    // Head scales with thickness but stays usable for thin arrows.
    let head_len = (width * 3.5).max(10.0).min(len);
    let head_w = head_len * 0.6;
    let base = b - unit * head_len;
    let perp = Vec2::new(-unit.y, unit.x) * head_w;
    // Shaft stops at the base of the head so the line doesn't poke through the tip.
    painter.line_segment([a, base], stroke);
    painter.add(egui::Shape::convex_polygon(
        vec![b, base + perp, base - perp],
        color,
        Stroke::NONE,
    ));
}
