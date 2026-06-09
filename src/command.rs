//! Undo/redo via a command stack. Every mutation to the document flows through
//! a `Command`, so every operation is reversible.

use uuid::Uuid;

use crate::document::{Document, ImageBlob, Item};

/// (x, y, w, h) snapshot of an item's rect.
pub type Rect4 = [f32; 4];

pub enum Command {
    /// Add an item at `index` (with optional backing image blob).
    Add { index: usize, item: Item, blob: Option<ImageBlob> },
    /// Remove the item at `index` (capturing it so it can be restored).
    Remove { index: usize, item: Item, blob: Option<ImageBlob> },
    /// Change an item's position/size (move or resize).
    Transform { id: Uuid, before: Rect4, after: Rect4 },
    /// Reorder the whole draw order to a new arrangement of item ids (z-ordering,
    /// e.g. bring-to-front / send-to-back, which may move several items at once).
    SetOrder { before: Vec<Uuid>, after: Vec<Uuid> },
    /// Several commands applied as a single undo step (group move/resize/delete).
    Batch(Vec<Command>),
    /// Change a text item's contents.
    SetText { id: Uuid, before: String, after: String },
    /// Change a text item's style (font size / color / background).
    SetTextStyle {
        id: Uuid,
        before: (f32, [u8; 4], Option<[u8; 4]>),
        after: (f32, [u8; 4], Option<[u8; 4]>),
    },
    /// Move or re-point an arrow (its two endpoints), as one undo step.
    SetArrow { id: Uuid, before: ([f32; 2], [f32; 2]), after: ([f32; 2], [f32; 2]) },
    /// Change an arrow's style (color / thickness).
    SetArrowStyle { id: Uuid, before: ([u8; 4], f32), after: ([u8; 4], f32) },
}

impl Command {
    fn apply(&self, doc: &mut Document, rect: ApplyDir) {
        match self {
            Command::Add { index, item, blob } => match rect {
                ApplyDir::Forward => insert(doc, *index, item.clone(), blob.clone()),
                ApplyDir::Backward => {
                    remove_at(doc, *index);
                }
            },
            Command::Remove { index, item, blob } => match rect {
                ApplyDir::Forward => {
                    remove_at(doc, *index);
                }
                ApplyDir::Backward => insert(doc, *index, item.clone(), blob.clone()),
            },
            Command::Transform { id, before, after } => {
                let target = if matches!(rect, ApplyDir::Forward) { after } else { before };
                if let Some(item) = doc.item_mut(*id) {
                    item.x = target[0];
                    item.y = target[1];
                    item.w = target[2];
                    item.h = target[3];
                }
            }
            Command::SetOrder { before, after } => {
                let order = if matches!(rect, ApplyDir::Forward) { after } else { before };
                set_order(doc, order);
            }
            Command::Batch(cmds) => match rect {
                // Forward: apply in order. Backward: undo in reverse order so the
                // document is restored exactly (important when child commands'
                // indices depend on one another, e.g. a multi-item delete).
                ApplyDir::Forward => {
                    for cmd in cmds {
                        cmd.apply(doc, ApplyDir::Forward);
                    }
                }
                ApplyDir::Backward => {
                    for cmd in cmds.iter().rev() {
                        cmd.apply(doc, ApplyDir::Backward);
                    }
                }
            },
            Command::SetText { id, before, after } => {
                let target = if matches!(rect, ApplyDir::Forward) { after } else { before };
                if let Some(item) = doc.item_mut(*id) {
                    if let crate::document::ItemKind::Text(t) = &mut item.kind {
                        t.text = target.clone();
                    }
                }
            }
            Command::SetTextStyle { id, before, after } => {
                let target = if matches!(rect, ApplyDir::Forward) { after } else { before };
                if let Some(item) = doc.item_mut(*id) {
                    if let crate::document::ItemKind::Text(t) = &mut item.kind {
                        t.font_size = target.0;
                        t.color = target.1;
                        t.background = target.2;
                    }
                }
            }
            Command::SetArrow { id, before, after } => {
                let target = if matches!(rect, ApplyDir::Forward) { after } else { before };
                if let Some(item) = doc.item_mut(*id) {
                    if let crate::document::ItemKind::Arrow(a) = &mut item.kind {
                        a.start = target.0;
                        a.end = target.1;
                    }
                }
            }
            Command::SetArrowStyle { id, before, after } => {
                let target = if matches!(rect, ApplyDir::Forward) { after } else { before };
                if let Some(item) = doc.item_mut(*id) {
                    if let crate::document::ItemKind::Arrow(a) = &mut item.kind {
                        a.color = target.0;
                        a.thickness = target.1;
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ApplyDir {
    Forward,
    Backward,
}

fn insert(doc: &mut Document, index: usize, item: Item, blob: Option<ImageBlob>) {
    let id = item.id;
    let idx = index.min(doc.items.len());
    doc.items.insert(idx, item);
    if let Some(b) = blob {
        doc.blobs.insert(id, b);
    }
}

/// Rearrange `doc.items` so they follow the order of ids in `order`. Items whose
/// id is absent from `order` keep their relative position at the end (stable).
fn set_order(doc: &mut Document, order: &[Uuid]) {
    doc.items
        .sort_by_key(|it| order.iter().position(|id| *id == it.id).unwrap_or(usize::MAX));
}

fn remove_at(doc: &mut Document, index: usize) {
    if index < doc.items.len() {
        let item = doc.items.remove(index);
        doc.blobs.remove(&item.id);
    }
}

#[derive(Default)]
pub struct UndoStack {
    undo: Vec<Command>,
    redo: Vec<Command>,
}

impl UndoStack {
    /// Apply a command and record it for undo. Clears the redo history.
    pub fn execute(&mut self, doc: &mut Document, cmd: Command) {
        cmd.apply(doc, ApplyDir::Forward);
        self.undo.push(cmd);
        self.redo.clear();
    }

    /// Record an already-applied change (e.g. a live drag) without re-applying.
    pub fn record(&mut self, cmd: Command) {
        self.undo.push(cmd);
        self.redo.clear();
    }

    pub fn undo(&mut self, doc: &mut Document) {
        if let Some(cmd) = self.undo.pop() {
            cmd.apply(doc, ApplyDir::Backward);
            self.redo.push(cmd);
        }
    }

    pub fn redo(&mut self, doc: &mut Document) {
        if let Some(cmd) = self.redo.pop() {
            cmd.apply(doc, ApplyDir::Forward);
            self.undo.push(cmd);
        }
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ArrowItem, Item, ItemKind, TextItem};

    fn text_item() -> Item {
        Item {
            id: uuid::Uuid::new_v4(),
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            kind: ItemKind::Text(TextItem::default()),
        }
    }

    fn arrow_item() -> Item {
        Item {
            id: uuid::Uuid::new_v4(),
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            kind: ItemKind::Arrow(ArrowItem {
                start: [0.0, 0.0],
                end: [10.0, 10.0],
                ..Default::default()
            }),
        }
    }

    #[test]
    fn set_arrow_undo_redo_restores_endpoints() {
        let mut doc = Document::default();
        let mut stack = UndoStack::default();
        let item = arrow_item();
        let id = item.id;
        doc.items.push(item);

        let before = ([0.0, 0.0], [10.0, 10.0]);
        let after = ([5.0, 6.0], [40.0, 12.0]);
        // Simulate a live re-point: mutate, then record without re-applying.
        if let ItemKind::Arrow(a) = &mut doc.item_mut(id).unwrap().kind {
            a.start = after.0;
            a.end = after.1;
        }
        stack.record(Command::SetArrow { id, before, after });

        stack.undo(&mut doc);
        match &doc.item(id).unwrap().kind {
            ItemKind::Arrow(a) => assert_eq!((a.start, a.end), before),
            _ => panic!("expected arrow"),
        }

        stack.redo(&mut doc);
        match &doc.item(id).unwrap().kind {
            ItemKind::Arrow(a) => assert_eq!((a.start, a.end), after),
            _ => panic!("expected arrow"),
        }
    }

    #[test]
    fn add_undo_redo() {
        let mut doc = Document::default();
        let mut stack = UndoStack::default();
        let item = text_item();
        let id = item.id;

        stack.execute(&mut doc, Command::Add { index: 0, item, blob: None });
        assert_eq!(doc.items.len(), 1);

        stack.undo(&mut doc);
        assert_eq!(doc.items.len(), 0);

        stack.redo(&mut doc);
        assert_eq!(doc.items.len(), 1);
        assert_eq!(doc.items[0].id, id);
    }

    #[test]
    fn transform_undo_restores_rect() {
        let mut doc = Document::default();
        let mut stack = UndoStack::default();
        let item = text_item();
        let id = item.id;
        doc.items.push(item);

        let before = [0.0, 0.0, 10.0, 10.0];
        let after = [50.0, 60.0, 200.0, 80.0];
        if let Some(it) = doc.item_mut(id) {
            it.x = after[0];
            it.y = after[1];
            it.w = after[2];
            it.h = after[3];
        }
        stack.record(Command::Transform { id, before, after });

        stack.undo(&mut doc);
        let it = doc.item(id).unwrap();
        assert_eq!([it.x, it.y, it.w, it.h], before);

        stack.redo(&mut doc);
        let it = doc.item(id).unwrap();
        assert_eq!([it.x, it.y, it.w, it.h], after);
    }

    #[test]
    fn set_order_undo_redo_restores_order() {
        let mut doc = Document::default();
        let mut stack = UndoStack::default();
        let ids: Vec<_> = (0..3).map(|_| text_item()).map(|mut it| {
            it.id = uuid::Uuid::new_v4();
            let id = it.id;
            doc.items.push(it);
            id
        }).collect();

        // Bring the first item to the front.
        let before = ids.clone();
        let after = vec![ids[1], ids[2], ids[0]];
        stack.execute(&mut doc, Command::SetOrder { before, after: after.clone() });
        assert_eq!(doc.items.iter().map(|i| i.id).collect::<Vec<_>>(), after);

        stack.undo(&mut doc);
        assert_eq!(doc.items.iter().map(|i| i.id).collect::<Vec<_>>(), ids);

        stack.redo(&mut doc);
        assert_eq!(doc.items.iter().map(|i| i.id).collect::<Vec<_>>(), after);
    }

    #[test]
    fn batch_undo_redo_restores_multi_delete() {
        let mut doc = Document::default();
        let mut stack = UndoStack::default();
        let ids: Vec<_> = (0..3).map(|_| text_item()).map(|mut it| {
            it.id = uuid::Uuid::new_v4();
            let id = it.id;
            doc.items.push(it);
            id
        }).collect();

        // Delete items at index 2 then 0 (highest-first, as the editor does).
        let cmds = vec![
            Command::Remove { index: 2, item: doc.items[2].clone(), blob: None },
            Command::Remove { index: 0, item: doc.items[0].clone(), blob: None },
        ];
        stack.execute(&mut doc, Command::Batch(cmds));
        assert_eq!(doc.items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![ids[1]]);

        stack.undo(&mut doc);
        assert_eq!(doc.items.iter().map(|i| i.id).collect::<Vec<_>>(), ids);

        stack.redo(&mut doc);
        assert_eq!(doc.items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![ids[1]]);
    }

    #[test]
    fn execute_clears_redo() {
        let mut doc = Document::default();
        let mut stack = UndoStack::default();
        stack.execute(&mut doc, Command::Add { index: 0, item: text_item(), blob: None });
        stack.undo(&mut doc);
        // A fresh action should drop the redo history.
        stack.execute(&mut doc, Command::Add { index: 0, item: text_item(), blob: None });
        stack.redo(&mut doc);
        assert_eq!(doc.items.len(), 1);
    }
}
