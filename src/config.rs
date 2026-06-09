//! User configuration: theme + configurable keyboard shortcuts, persisted to disk.

use std::path::PathBuf;

use egui::Key;
use serde::{Deserialize, Serialize};

/// Every user-triggerable action that can be bound to a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    New,
    Open,
    Save,
    SaveAs,
    AddImage,
    AddText,
    ArrowTool,
    Paste,
    Copy,
    Cut,
    Delete,
    Undo,
    Redo,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    SelectAll,
    Deselect,
}

impl Action {
    /// All actions, in the order shown in the settings dialog.
    pub const ALL: [Action; 18] = [
        Action::New,
        Action::Open,
        Action::Save,
        Action::SaveAs,
        Action::AddImage,
        Action::AddText,
        Action::ArrowTool,
        Action::Paste,
        Action::Copy,
        Action::Cut,
        Action::Delete,
        Action::Undo,
        Action::Redo,
        Action::ZoomIn,
        Action::ZoomOut,
        Action::ZoomReset,
        Action::SelectAll,
        Action::Deselect,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Action::New => "New canvas",
            Action::Open => "Open…",
            Action::Save => "Save",
            Action::SaveAs => "Save as…",
            Action::AddImage => "Add image…",
            Action::AddText => "Add text box",
            Action::ArrowTool => "Arrow tool",
            Action::Paste => "Paste",
            Action::Copy => "Copy",
            Action::Cut => "Cut",
            Action::Delete => "Delete selection",
            Action::Undo => "Undo",
            Action::Redo => "Redo",
            Action::ZoomIn => "Zoom in",
            Action::ZoomOut => "Zoom out",
            Action::ZoomReset => "Reset zoom",
            Action::SelectAll => "Select all",
            Action::Deselect => "Deselect",
        }
    }

    fn default_shortcut(self) -> Shortcut {
        use Action::*;
        let cmd = |key| Shortcut::new(true, false, false, key);
        let cmd_shift = |key| Shortcut::new(true, true, false, key);
        let plain = |key| Shortcut::new(false, false, false, key);
        match self {
            New => cmd(Key::N),
            Open => cmd(Key::O),
            Save => cmd(Key::S),
            SaveAs => cmd_shift(Key::S),
            AddImage => cmd(Key::I),
            AddText => cmd(Key::T),
            ArrowTool => plain(Key::A),
            Paste => cmd(Key::V),
            Copy => cmd(Key::C),
            Cut => cmd(Key::X),
            Delete => plain(Key::Delete),
            Undo => cmd(Key::Z),
            Redo => cmd_shift(Key::Z),
            ZoomIn => cmd(Key::Equals),
            ZoomOut => cmd(Key::Minus),
            ZoomReset => cmd(Key::Num0),
            SelectAll => cmd(Key::A),
            Deselect => plain(Key::Escape),
        }
    }
}

/// A key combination. `command` maps to Ctrl on Windows/Linux and Cmd on macOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Shortcut {
    pub fn new(command: bool, shift: bool, alt: bool, key: Key) -> Self {
        Self { command, shift, alt, key }
    }

    /// Human-readable representation, e.g. "Ctrl+Shift+S".
    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.command {
            parts.push(if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" });
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push(if cfg!(target_os = "macos") { "Option" } else { "Alt" });
        }
        let key = self.key.name();
        let mut s = parts.join("+");
        if !s.is_empty() {
            s.push('+');
        }
        s.push_str(key);
        s
    }
}

/// Ordered list so the settings UI is stable across runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyMap {
    pub bindings: Vec<(Action, Shortcut)>,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self {
            bindings: Action::ALL.iter().map(|&a| (a, a.default_shortcut())).collect(),
        }
    }
}

impl KeyMap {
    pub fn get(&self, action: Action) -> Option<Shortcut> {
        self.bindings.iter().find(|(a, _)| *a == action).map(|(_, s)| *s)
    }

    /// The action bound to an exact key combination, if any.
    pub fn action_for(&self, shortcut: Shortcut) -> Option<Action> {
        self.bindings.iter().find(|(_, s)| *s == shortcut).map(|(a, _)| *a)
    }

    pub fn set(&mut self, action: Action, shortcut: Shortcut) {
        if let Some(entry) = self.bindings.iter_mut().find(|(a, _)| *a == action) {
            entry.1 = shortcut;
        } else {
            self.bindings.push((action, shortcut));
        }
    }

    /// Migrate a deserialized keymap so newly-added actions get their defaults.
    fn ensure_complete(&mut self) {
        for action in Action::ALL {
            if self.get(action).is_none() {
                self.set(action, action.default_shortcut());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub theme: Theme,
    pub keymap: KeyMap,
}

impl Default for Config {
    fn default() -> Self {
        Self { theme: Theme::Dark, keymap: KeyMap::default() }
    }
}

impl Config {
    fn path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))?;
        Some(base.join("refhelper").join("config.json"))
    }

    /// Load config from disk, falling back to defaults on any error.
    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Config>(&bytes) {
                Ok(mut cfg) => {
                    cfg.keymap.ensure_complete();
                    cfg
                }
                Err(e) => {
                    log::warn!("failed to parse config, using defaults: {e}");
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    /// Persist config to disk. Errors are logged, not fatal.
    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match serde_json::to_vec_pretty(self) {
            Ok(bytes) => {
                if let Err(e) = std::fs::write(&path, bytes) {
                    log::warn!("failed to save config: {e}");
                }
            }
            Err(e) => log::warn!("failed to serialize config: {e}"),
        }
    }
}
