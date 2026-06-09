//! egui "chrome" around the canvas: menu bar, status bar, the image right-click
//! context menu, the floating text-style popup, and the settings dialog (theme +
//! configurable keyboard shortcuts).

use egui::Color32;

use crate::config::{Action, Shortcut, Theme};
use crate::document::ItemKind;
use crate::editor::{Editor, Tool};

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
                action_item(ui, editor, Action::ArrowTool);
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

            // Tool toggle: pointer vs. arrow-drawing.
            ui.separator();
            if ui.selectable_label(editor.tool == Tool::Select, "Select").clicked() {
                editor.tool = Tool::Select;
            }
            if ui.selectable_label(editor.tool == Tool::Arrow, "Arrow").clicked() {
                editor.tool = Tool::Arrow;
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

/// Right-click menu on the canvas. Images and text boxes each get a menu; the
/// right-clicked item is already selected by `canvas_interaction`.
pub fn canvas_context_menu(editor: &mut Editor, response: &egui::Response) {
    match editor.selected_item_kind() {
        Some(ItemKind::Image(_)) => {
            response.context_menu(|ui| {
                if ui.button("Copy to clipboard").clicked() {
                    editor.copy_selection();
                    ui.close();
                }
                if ui.button("Export image…").clicked() {
                    editor.export_selected_image();
                    ui.close();
                }
                ui.separator();
                order_menu_items(ui, editor);
                ui.separator();
                if ui.button("Delete").clicked() {
                    editor.delete_selection();
                    ui.close();
                }
            });
        }
        Some(ItemKind::Text(_)) => {
            response.context_menu(|ui| {
                if ui.button("Copy to clipboard").clicked() {
                    editor.copy_selection();
                    ui.close();
                }
                ui.separator();
                order_menu_items(ui, editor);
                ui.separator();
                if ui.button("Delete").clicked() {
                    editor.delete_selection();
                    ui.close();
                }
            });
        }
        Some(ItemKind::Arrow(_)) => {
            response.context_menu(|ui| {
                order_menu_items(ui, editor);
                ui.separator();
                if ui.button("Delete").clicked() {
                    editor.delete_selection();
                    ui.close();
                }
            });
        }
        None => {}
    }
}

/// Shared z-ordering entries for the canvas context menus.
fn order_menu_items(ui: &mut egui::Ui, editor: &mut Editor) {
    if ui.button("Bring to front").clicked() {
        editor.bring_to_front();
        ui.close();
    }
    if ui.button("Send to back").clicked() {
        editor.send_to_back();
        ui.close();
    }
}

/// Floating style controls for a text box, shown next to it while it is being
/// edited and dismissed automatically when the edit ends. Replaces the text
/// half of the old inspector.
pub fn text_style_popup(editor: &mut Editor, ctx: &egui::Context) {
    let Some(anchor) = editor.editing_text_screen_rect() else { return };
    let Some((mut size, color, bg)) = editor.selected_text_style() else { return };
    let mut next = (size, color, bg);

    egui::Area::new(egui::Id::new("text_style_popup"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(anchor.left(), anchor.bottom() + 8.0))
        .show(ctx, |ui| {
            egui::Frame::popup(&ctx.global_style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Font size");
                    ui.add(egui::DragValue::new(&mut size).range(6.0..=200.0).speed(0.5));
                });
                next.0 = size;

                ui.horizontal(|ui| {
                    ui.label("Text color");
                    let mut c =
                        Color32::from_rgba_unmultiplied(color[0], color[1], color[2], color[3]);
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

                ui.separator();
                if ui.button("Delete").clicked() {
                    editor.delete_selection();
                }
            });
        });

    editor.set_selected_text_style(next);
    editor.commit_style_if_idle(ctx);
}

/// Floating style controls for the selected arrow: color + thickness. Shown
/// whenever a single arrow is the primary selection.
pub fn arrow_style_popup(editor: &mut Editor, ctx: &egui::Context) {
    let Some(anchor) = editor.selected_arrow_anchor() else { return };
    let Some((color, mut thickness)) = editor.selected_arrow_style() else { return };
    let mut next_color = color;

    egui::Area::new(egui::Id::new("arrow_style_popup"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(anchor.x, anchor.y + 12.0))
        .show(ctx, |ui| {
            egui::Frame::popup(&ctx.global_style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Color");
                    let mut c =
                        Color32::from_rgba_unmultiplied(color[0], color[1], color[2], color[3]);
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        next_color = c.to_array();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Thickness");
                    ui.add(egui::DragValue::new(&mut thickness).range(1.0..=40.0).speed(0.2));
                });
                ui.separator();
                if ui.button("Delete").clicked() {
                    editor.delete_selection();
                }
            });
        });

    editor.set_selected_arrow_style(next_color, thickness);
    editor.commit_arrow_style_if_idle(ctx);
}

pub fn settings_window(editor: &mut Editor, ctx: &egui::Context) {
    if !editor.settings_open {
        return;
    }

    // Key capture while rebinding happens at the winit layer (Editor::handle_key).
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
