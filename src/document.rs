//! The canvas document: items (images / text boxes) and their backing image bytes.

use std::collections::HashMap;

use egui::{Pos2, Rect, Vec2};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Raw bytes of an imported image, kept so the canvas is self-contained and
/// any image can be copied or exported back out in its original encoding.
#[derive(Debug, Clone)]
pub struct ImageBlob {
    pub bytes: Vec<u8>,
    pub ext: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextItem {
    pub text: String,
    pub font_size: f32,
    pub color: [u8; 4],
    /// Optional background fill behind the text.
    pub background: Option<[u8; 4]>,
}

impl Default for TextItem {
    fn default() -> Self {
        Self {
            text: String::new(),
            font_size: 20.0,
            color: [230, 230, 230, 255],
            background: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageMeta {
    /// File extension of the backing blob (e.g. "png"); blob is keyed by item id.
    pub ext: String,
    /// Natural pixel size, used to preserve aspect ratio on resize.
    pub natural: [f32; 2],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ItemKind {
    Image(ImageMeta),
    Text(TextItem),
}

/// A single placed object on the canvas. Coordinates are in canvas space.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: Uuid,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub kind: ItemKind,
}

impl Item {
    pub fn rect(&self) -> Rect {
        Rect::from_min_size(Pos2::new(self.x, self.y), Vec2::new(self.w, self.h))
    }

    pub fn set_rect(&mut self, r: Rect) {
        self.x = r.min.x;
        self.y = r.min.y;
        self.w = r.width().max(1.0);
        self.h = r.height().max(1.0);
    }

    pub fn is_image(&self) -> bool {
        matches!(self.kind, ItemKind::Image(_))
    }
}

/// On-disk JSON shape stored inside the `.ref` bundle.
#[derive(Serialize, Deserialize)]
pub struct CanvasFile {
    pub version: u32,
    pub items: Vec<Item>,
}

pub const CANVAS_VERSION: u32 = 1;

/// The full in-memory document.
#[derive(Default)]
pub struct Document {
    pub items: Vec<Item>,
    pub blobs: HashMap<Uuid, ImageBlob>,
}

impl Document {
    pub fn item(&self, id: Uuid) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn item_mut(&mut self, id: Uuid) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    pub fn index_of(&self, id: Uuid) -> Option<usize> {
        self.items.iter().position(|i| i.id == id)
    }

    /// Top-most item whose rect contains the given canvas point.
    pub fn hit_test(&self, p: Pos2) -> Option<Uuid> {
        self.items.iter().rev().find(|i| i.rect().contains(p)).map(|i| i.id)
    }
}

/// View transform mapping canvas coordinates to screen pixels.
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    /// Screen position (px) of canvas origin (0,0).
    pub offset: Vec2,
    pub zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { offset: Vec2::ZERO, zoom: 1.0 }
    }
}

impl Camera {
    pub fn canvas_to_screen(&self, p: Pos2) -> Pos2 {
        Pos2::new(p.x * self.zoom + self.offset.x, p.y * self.zoom + self.offset.y)
    }

    pub fn screen_to_canvas(&self, p: Pos2) -> Pos2 {
        Pos2::new((p.x - self.offset.x) / self.zoom, (p.y - self.offset.y) / self.zoom)
    }

    pub fn rect_to_screen(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.canvas_to_screen(r.min), self.canvas_to_screen(r.max))
    }

    /// Zoom toward an anchor point (in screen space), keeping it stationary.
    pub fn zoom_at(&mut self, anchor: Pos2, factor: f32) {
        let before = self.screen_to_canvas(anchor);
        self.zoom = (self.zoom * factor).clamp(0.05, 40.0);
        let after = self.screen_to_canvas(anchor);
        // Shift offset so `before` stays under the anchor.
        self.offset += (after - before) * self.zoom;
    }
}
