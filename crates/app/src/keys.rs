//! Rebindable hotkeys (spec §13).

use egui::{Key, Modifiers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Action {
    Seen,
    Sound,
    Death,
    RallyHab,
    Fob,
    Vehicle,
    Cleared,
    Friendly,
    Select,
    Plan,
    Live,
    PlayPause,
    Now,
    Undo,
    Redo,
    Delete,
    HeatMode,
    Grid,
    StepBack,
    StepForward,
    LogOutcome,
    View3d,
    Tilt,
    Exposure,
    Route,
    Command,
    Bearing,
}

impl Action {
    pub const ALL: [Action; 27] = [
        Action::Seen,
        Action::Sound,
        Action::Bearing,
        Action::Death,
        Action::RallyHab,
        Action::Fob,
        Action::Vehicle,
        Action::Cleared,
        Action::Friendly,
        Action::Select,
        Action::Plan,
        Action::Live,
        Action::PlayPause,
        Action::Now,
        Action::Undo,
        Action::Redo,
        Action::Delete,
        Action::HeatMode,
        Action::Grid,
        Action::StepBack,
        Action::StepForward,
        Action::LogOutcome,
        Action::View3d,
        Action::Tilt,
        Action::Exposure,
        Action::Route,
        Action::Command,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Action::Seen => "Mark: seen",
            Action::Sound => "Mark: sound",
            Action::Bearing => "Mark: bearing (a direction called to the enemy)",
            Action::Death => "Mark: teammate death",
            Action::RallyHab => "Mark: rally (again to pick rally or HAB)",
            Action::Fob => "Mark: FOB",
            Action::Vehicle => "Mark: vehicle",
            Action::Cleared => "Mark: cleared area",
            Action::Friendly => "Mark: friendly (again to pick the kind)",
            Action::Select => "Select / cancel",
            Action::Plan => "Fork a plan at this match time",
            Action::Live => "Back to Live",
            Action::PlayPause => "Play / pause",
            Action::Now => "Jump to now",
            Action::Undo => "Undo",
            Action::Redo => "Redo",
            Action::Delete => "Delete selected",
            Action::HeatMode => "Heat: likelihood / headcount",
            Action::Grid => "Grid on/off",
            Action::StepBack => "Scrub back 10 s",
            Action::StepForward => "Scrub forward 10 s",
            Action::LogOutcome => "Log an outcome",
            Action::View3d => "Map: 2D / 3D",
            Action::Tilt => "Map: snap top-down / angled",
            Action::Exposure => "Exposure tool on/off",
            Action::Route => "Route tool on/off",
            Action::Command => "Find a place or a command",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chord {
    pub key: String,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
}

impl Chord {
    pub fn new(key: Key) -> Chord {
        Chord { key: key.name().to_string(), ctrl: false, shift: false, alt: false }
    }
    pub fn ctrl(key: Key) -> Chord {
        Chord { ctrl: true, ..Chord::new(key) }
    }
    pub fn key(&self) -> Option<Key> {
        Key::from_name(&self.key)
    }
    pub fn text(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        s.push_str(&self.key);
        s
    }
    pub fn matches(&self, key: Key, m: Modifiers) -> bool {
        self.key() == Some(key) && self.ctrl == m.command && self.shift == m.shift && self.alt == m.alt
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keymap {
    pub binds: BTreeMap<Action, Chord>,
}

impl Default for Keymap {
    fn default() -> Self {
        use Action::*;
        let mut b = BTreeMap::new();
        for (a, c) in [
            (Seen, Chord::new(Key::S)),
            (Sound, Chord::new(Key::H)),
            (Bearing, Chord::new(Key::B)),
            (Death, Chord::new(Key::D)),
            (RallyHab, Chord::new(Key::R)),
            (Fob, Chord::new(Key::F)),
            (Vehicle, Chord::new(Key::V)),
            (Cleared, Chord::new(Key::C)),
            (Friendly, Chord::new(Key::G)),
            (Select, Chord::new(Key::Escape)),
            (Plan, Chord::new(Key::P)),
            (Live, Chord::new(Key::L)),
            (PlayPause, Chord::new(Key::Space)),
            (Now, Chord::new(Key::N)),
            (Undo, Chord::ctrl(Key::Z)),
            (Redo, Chord::ctrl(Key::Y)),
            (Delete, Chord::new(Key::Delete)),
            (HeatMode, Chord::new(Key::M)),
            (Grid, Chord::new(Key::K)),
            (StepBack, Chord::new(Key::ArrowLeft)),
            (StepForward, Chord::new(Key::ArrowRight)),
            (LogOutcome, Chord::new(Key::O)),
            (View3d, Chord::new(Key::T)),
            (Tilt, Chord::new(Key::Y)),
            (Exposure, Chord::new(Key::X)),
            (Route, Chord::new(Key::U)),
            (Command, Chord::ctrl(Key::K)),
        ] {
            b.insert(a, c);
        }
        Keymap { binds: b }
    }
}

impl Keymap {
    /// Actions triggered by this frame's key presses (ignored while a text field has focus).
    pub fn pressed(&self, ctx: &egui::Context) -> Vec<Action> {
        if ctx.egui_wants_keyboard_input() {
            return Vec::new();
        }
        let mut out = Vec::new();
        ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key { key, pressed: true, modifiers, repeat, .. } = ev {
                    for (a, c) in &self.binds {
                        if c.matches(*key, *modifiers) && (!*repeat || matches!(a, Action::StepBack | Action::StepForward)) {
                            out.push(*a);
                        }
                    }
                }
            }
        });
        out
    }
    /// Give actions added since this keymap was saved their default key, unless that key is taken.
    pub fn fill_defaults(&mut self) {
        for (a, c) in Keymap::default().binds {
            if !self.binds.contains_key(&a) && !self.binds.values().any(|b| b.text() == c.text()) {
                self.binds.insert(a, c);
            }
        }
    }
    pub fn text(&self, a: Action) -> String {
        self.binds.get(&a).map(|c| c.text()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_binds_are_unique_and_roundtrip() {
        let k = Keymap::default();
        let mut seen = std::collections::HashSet::new();
        for c in k.binds.values() {
            assert!(seen.insert(c.text()), "duplicate {}", c.text());
            assert!(c.key().is_some(), "unknown key {}", c.key);
        }
        let j = serde_json::to_string(&k).unwrap();
        let back: Keymap = serde_json::from_str(&j).unwrap();
        assert_eq!(back, k);
        assert_eq!(k.text(Action::Undo), "Ctrl+Z");
    }

    #[test]
    fn old_keymaps_get_new_actions() {
        let mut k = Keymap::default();
        k.binds.remove(&Action::View3d);
        k.fill_defaults();
        assert_eq!(k.text(Action::View3d), "T");
    }
}
