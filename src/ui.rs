//! egui "chrome" around the canvas: menu bar, status bar, inspector side panel,
//! and the settings dialog (theme + configurable keyboard shortcuts).

use egui::{Color32, Key};

use crate::config::{Action, Shortcut, Theme};
use crate::document::ItemKind;
use crate::editor::Editor;

/// A menu entry that performs an action and shows its bound shortcut.
fn action_item(ui: &mut egui::Ui, editor: &mut Editor, action: Action) {
    let shortcut = editor.config.keymap.get(action).map(|s| s.label()).unwrap_or_default();
    let resp = ui.add(egui::Button::new(action.label()).shortcut_text(shortcut));
    if resp.clicked() {
        editor.perform(action);
        ui.close();
    }
}

pub fn menu_bar(editor: &mut Editor, ui: &mut egui::Ui) {
    egui::Panel::top("menu_bar").show_inside(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                action_item(ui, editor, Action::New);
                action_item(ui, editor, Action::Open);
                action_item(ui, editor, Action::Save);
                action_item(ui, editor, Action::SaveAs);
                ui.separator();
                if ui.button("Export selected image…").clicked() {
                    editor.export_selected_image();
                    ui.close();
                }
            });

            ui.menu_button("Edit", |ui| {
                action_item(ui, editor, Action::Undo);
                action_item(ui, editor, Action::Redo);
                ui.separator();
                action_item(ui, editor, Action::Cut);
                action_item(ui, editor, Action::Copy);
                action_item(ui, editor, Action::Paste);
                action_item(ui, editor, Action::Delete);
                ui.separator();
                action_item(ui, editor, Action::SelectAll);
                action_item(ui, editor, Action::Deselect);
            });

            ui.menu_button("Insert", |ui| {
                action_item(ui, editor, Action::AddImage);
                action_item(ui, editor, Action::AddText);
            });

            ui.menu_button("View", |ui| {
                action_item(ui, editor, Action::ZoomIn);
                action_item(ui, editor, Action::ZoomOut);
                action_item(ui, editor, Action::ZoomReset);
                ui.separator();
                let mut theme = editor.config.theme;
                ui.label("Theme");
                if ui.radio_value(&mut theme, Theme::Light, "Light").clicked()
                    || ui.radio_value(&mut theme, Theme::Dark, "Dark").clicked()
                {
                    editor.config.theme = theme;
                    editor.config.save();
                }
            });

            if ui.button("Settings").clicked() {
                editor.settings_open = true;
            }

            // Right-aligned quick theme toggle.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (icon, next) = match editor.config.theme {
                    Theme::Dark => ("☀ Light", Theme::Light),
                    Theme::Light => ("🌙 Dark", Theme::Dark),
                };
                if ui.button(icon).clicked() {
                    editor.config.theme = next;
                    editor.config.save();
                }
            });
        });
    });
}

pub fn status_bar(editor: &mut Editor, ui: &mut egui::Ui) {
    egui::Panel::bottom("status_bar").show_inside(ui, |ui| {
        ui.horizontal(|ui| {
            if let Some(status) = &editor.status {
                ui.label(status);
            } else {
                ui.label("Drag images in, paste from the clipboard, or use Insert.");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(format!("{:.0}%", editor.camera.zoom * 100.0));
                ui.separator();
                ui.label(format!("{} items", editor.doc.items.len()));
            });
        });
    });
}

pub fn inspector(editor: &mut Editor, ui: &mut egui::Ui) {
    egui::Panel::right("inspector").resizable(false).default_size(220.0).show_inside(ui, |ui| {
        ui.heading("Inspector");
        ui.separator();

        let Some(id) = editor.selected_id() else {
            ui.label("Nothing selected.");
            ui.add_space(8.0);
            ui.label("Click an item to select it. Double-click a text box to edit it.");
            return;
        };

        let is_image = matches!(editor.selected_item_kind(), Some(ItemKind::Image(_)));
        if is_image {
            if let Some(tex) = editor.texture_id(id) {
                let avail = ui.available_width().min(200.0);
                ui.add(
                    egui::Image::new(egui::load::SizedTexture::new(
                        tex,
                        egui::vec2(avail, avail * 0.66),
                    ))
                    .maintain_aspect_ratio(true)
                    .fit_to_exact_size(egui::vec2(avail, avail)),
                );
            }
            ui.add_space(6.0);
            if ui.button("Copy to clipboard").clicked() {
                editor.copy_selection();
            }
            if ui.button("Export image…").clicked() {
                editor.export_selected_image();
            }
        } else if let Some((mut size, color, bg)) = editor.selected_text_style() {
            let mut next = (size, color, bg);
            ui.horizontal(|ui| {
                ui.label("Font size");
                ui.add(egui::DragValue::new(&mut size).range(6.0..=200.0).speed(0.5));
            });
            next.0 = size;

            ui.horizontal(|ui| {
                ui.label("Text color");
                let mut c = Color32::from_rgba_unmultiplied(color[0], color[1], color[2], color[3]);
                if ui.color_edit_button_srgba(&mut c).changed() {
                    next.1 = c.to_array();
                }
            });

            let mut has_bg = bg.is_some();
            ui.checkbox(&mut has_bg, "Background fill");
            if has_bg {
                let mut b = bg.unwrap_or([20, 20, 20, 200]);
                ui.horizontal(|ui| {
                    ui.label("Background");
                    let mut c = Color32::from_rgba_unmultiplied(b[0], b[1], b[2], b[3]);
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        b = c.to_array();
                    }
                });
                next.2 = Some(b);
            } else {
                next.2 = None;
            }

            editor.set_selected_text_style(next);
            let ctx = ui.ctx().clone();
            editor.commit_style_if_idle(&ctx);
        }

        ui.add_space(10.0);
        ui.separator();
        if ui.button("Delete").clicked() {
            editor.delete_selection();
        }
    });
}

pub fn settings_window(editor: &mut Editor, ctx: &egui::Context) {
    if !editor.settings_open {
        return;
    }

    // While rebinding, capture the next key chord (Esc cancels).
    if let Some(action) = editor.rebinding {
        let captured = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        if let Some((key, modifiers)) = captured {
            if key == Key::Escape {
                editor.rebinding = None;
            } else {
                let shortcut = Shortcut::new(modifiers.command, modifiers.shift, modifiers.alt, key);
                editor.config.keymap.set(action, shortcut);
                editor.config.save();
                editor.rebinding = None;
            }
        }
    }

    let mut open = editor.settings_open;
    egui::Window::new("Settings")
        .open(&mut open)
        .resizable(true)
        .default_width(360.0)
        .show(ctx, |ui| {
            ui.heading("Appearance");
            ui.horizontal(|ui| {
                ui.label("Theme");
                let mut theme = editor.config.theme;
                let mut changed = false;
                changed |= ui.radio_value(&mut theme, Theme::Light, "Light").changed();
                changed |= ui.radio_value(&mut theme, Theme::Dark, "Dark").changed();
                if changed {
                    editor.config.theme = theme;
                    editor.config.save();
                }
            });

            ui.add_space(8.0);
            ui.heading("Keyboard shortcuts");
            ui.label("Click a shortcut to rebind it.");
            ui.add_space(4.0);

            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                egui::Grid::new("shortcut_grid").num_columns(2).striped(true).show(ui, |ui| {
                    let bindings: Vec<(Action, Shortcut)> = editor.config.keymap.bindings.clone();
                    for (action, shortcut) in bindings {
                        ui.label(action.label());
                        let rebinding_this = editor.rebinding == Some(action);
                        let text = if rebinding_this {
                            "Press keys… (Esc to cancel)".to_string()
                        } else {
                            shortcut.label()
                        };
                        let btn = egui::Button::new(text).min_size(egui::vec2(170.0, 0.0));
                        if ui.add(btn).clicked() {
                            editor.rebinding = Some(action);
                        }
                        ui.end_row();
                    }
                });
            });

            ui.add_space(8.0);
            if ui.button("Reset shortcuts to defaults").clicked() {
                editor.config.keymap = crate::config::KeyMap::default();
                editor.config.save();
            }
        });
    editor.settings_open = open;
}
