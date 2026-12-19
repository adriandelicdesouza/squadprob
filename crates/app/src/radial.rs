//! Nested radial (pie) menus, ported from v1's radial.ts.
//!
//! A menu is a stack of rings. Picking an item with children drills into
//! them; a leaf item returns its action. The centre button goes back a level
//! (or closes at the top), or runs the ring's own centre item when it has one.

use egui::{Align2, Color32, Pos2, Rect, Stroke, StrokeKind, Vec2};

const KEYS: [egui::Key; 9] = [
    egui::Key::Num1,
    egui::Key::Num2,
    egui::Key::Num3,
    egui::Key::Num4,
    egui::Key::Num5,
    egui::Key::Num6,
    egui::Key::Num7,
    egui::Key::Num8,
    egui::Key::Num9,
];

#[derive(Clone)]
pub struct Node<A: Clone> {
    pub label: String,
    pub title: String,
    pub color: Color32,
    /// Degrees clockwise from straight up. Default spreads items evenly.
    pub angle: Option<f32>,
    pub kids: Option<Ring<A>>,
    pub act: Option<A>,
}

impl<A: Clone> Node<A> {
    pub fn leaf(label: impl Into<String>, color: Color32, act: A) -> Self {
        let label = label.into();
        Node { title: label.clone(), label, color, angle: None, kids: None, act: Some(act) }
    }
    pub fn sub(label: impl Into<String>, color: Color32, kids: Ring<A>) -> Self {
        let label = label.into();
        Node { title: label.clone(), label, color, angle: None, kids: Some(kids), act: None }
    }
    pub fn titled(mut self, t: impl Into<String>) -> Self {
        self.title = t.into();
        self
    }
    pub fn at(mut self, deg: f32) -> Self {
        self.angle = Some(deg);
        self
    }
}

#[derive(Clone)]
pub struct Ring<A: Clone> {
    pub title: String,
    pub items: Vec<Node<A>>,
    /// Centre button: a shortcut item (e.g. "?" for unknown heading). Otherwise Back / Close.
    pub center: Option<Box<Node<A>>>,
}

impl<A: Clone> Ring<A> {
    pub fn new(title: impl Into<String>, items: Vec<Node<A>>) -> Self {
        Ring { title: title.into(), items, center: None }
    }
    pub fn with_center(mut self, c: Node<A>) -> Self {
        self.center = Some(Box::new(c));
        self
    }
}

pub enum Outcome<A> {
    /// Stay open (drilled in or went back).
    Stay,
    /// Close without doing anything.
    Close,
    /// Run this action, then close.
    Act(A),
}

pub struct Menu<A: Clone> {
    pub at: Pos2,
    stack: Vec<Ring<A>>,
    /// Degrees added to items with a fixed angle (the compass ring), so north points where map
    /// north is on screen. 0 in 2D; the camera's turn in 3D.
    turn: f32,
}

/// Shared with the compass ring and the heading drag tooltip.
pub const COMPASS: [(&str, f32); 8] = [("N", 0.0), ("NE", 45.0), ("E", 90.0), ("SE", 135.0), ("S", 180.0), ("SW", 225.0), ("W", 270.0), ("NW", 315.0)];

/// Compass name for a bearing in degrees clockwise from north.
pub fn compass_name(bearing: f32) -> &'static str {
    let i = ((bearing.rem_euclid(360.0) + 22.5) / 45.0) as usize % 8;
    COMPASS[i].0
}

/// World heading (atan2(dy, dx), y down) for a compass bearing.
pub fn heading_of_bearing(bearing: f32) -> f32 {
    let b = bearing.to_radians();
    (-b.cos()).atan2(b.sin())
}

/// Bearing in degrees clockwise from north for a world heading.
pub fn bearing_of_heading(h: f32) -> f32 {
    let (dx, dy) = (h.cos(), h.sin());
    (dx.atan2(-dy).to_degrees() + 360.0) % 360.0
}

/// The eight-point heading ring, with "?" for unknown direction at the centre.
pub fn heading_ring<A: Clone>(title: &str, unknown: A, make: impl Fn(f32) -> A, color: Color32) -> Ring<A> {
    let items = COMPASS
        .iter()
        .map(|(name, b)| Node::leaf(*name, color, make(heading_of_bearing(*b))).at(*b).titled(format!("Heading {name}")))
        .collect();
    Ring::new(title, items).with_center(Node::leaf("?", Color32::from_rgb(139, 152, 168), unknown).titled("Direction unknown"))
}

impl<A: Clone> Menu<A> {
    pub fn new(at: Pos2, root: Ring<A>) -> Self {
        Menu { at, stack: vec![root], turn: 0.0 }
    }

    /// Turn compass items by `deg` (clockwise), for a view where north is not up.
    pub fn turned(mut self, deg: f32) -> Self {
        self.turn = deg;
        self
    }

    pub fn top(&self) -> &Ring<A> {
        self.stack.last().expect("menu has a ring")
    }

    fn radius(n: usize) -> f32 {
        62.0 + (n as f32 - 5.0).max(0.0) * 5.0
    }

    /// Centre of item `i` and its hit box.
    fn item_geom(&self, i: usize) -> (Pos2, Rect) {
        let ring = self.top();
        let n = ring.items.len().max(1);
        let node = &ring.items[i];
        let deg = node.angle.map_or(360.0 * i as f32 / n as f32, |a| a + self.turn);
        let r = Self::radius(n);
        let a = deg.to_radians();
        let c = self.at + Vec2::new(a.sin(), -a.cos()) * r;
        let w = (node.label.chars().count() as f32 * 7.0 + 22.0).max(64.0);
        (c, Rect::from_center_size(c, Vec2::new(w, 24.0)))
    }

    fn center_rect(&self) -> Rect {
        Rect::from_center_size(self.at, Vec2::new(44.0, 26.0))
    }

    fn pick(&mut self, node: Node<A>) -> Outcome<A> {
        if let Some(kids) = node.kids {
            self.stack.push(kids);
            Outcome::Stay
        } else if let Some(a) = node.act {
            Outcome::Act(a)
        } else {
            Outcome::Close
        }
    }

    pub fn back(&mut self) -> Outcome<A> {
        if self.stack.len() > 1 {
            self.stack.pop();
            Outcome::Stay
        } else {
            Outcome::Close
        }
    }

    /// Number key `k` (0-based) picks that item.
    pub fn pick_index(&mut self, k: usize) -> Outcome<A> {
        if k < self.top().items.len() {
            let node = self.top().items[k].clone();
            self.pick(node)
        } else {
            Outcome::Stay
        }
    }

    /// The centre key (0 or Enter): the centre item, or back.
    pub fn press_center(&mut self) -> Outcome<A> {
        match self.top().center.clone() {
            Some(c) => self.pick(*c),
            None => self.back(),
        }
    }

    /// Mouse click: picks an item or the centre, or closes when clicked outside.
    pub fn click(&mut self, pos: Pos2) -> Outcome<A> {
        for i in 0..self.top().items.len() {
            if self.item_geom(i).1.contains(pos) {
                let node = self.top().items[i].clone();
                return self.pick(node);
            }
        }
        if self.center_rect().contains(pos) {
            return self.press_center();
        }
        Outcome::Close
    }

    pub fn draw(&self, painter: &egui::Painter, hover: Option<Pos2>) {
        let ring = self.top();
        painter.circle_filled(self.at, 4.0, crate::style::ACCENT);
        for (i, node) in ring.items.iter().enumerate() {
            let (c, r) = self.item_geom(i);
            let hot = hover.is_some_and(|h| r.contains(h));
            let fill = if hot { node.color.gamma_multiply(0.55) } else { Color32::from_rgba_unmultiplied(20, 23, 28, 238) };
            painter.rect_filled(r, 12.0, fill);
            painter.rect_stroke(r, 12.0, Stroke::new(1.5, node.color), StrokeKind::Inside);
            let mut text = node.label.clone();
            if node.kids.is_some() {
                text.push_str("  ›");
            }
            // number keys pick; numeric items already show their value, so no prefix
            if ring.items.len() <= 9 && !node.label.chars().all(|c| c.is_ascii_digit()) {
                text = format!("{}  {}", i + 1, text);
            }
            painter.text(c, Align2::CENTER_CENTER, text, egui::FontId::proportional(12.0), crate::style::TEXT);
        }
        let cr = self.center_rect();
        let hot = hover.is_some_and(|h| cr.contains(h));
        painter.rect_filled(cr, 13.0, if hot { Color32::from_rgb(60, 66, 76) } else { Color32::from_rgba_unmultiplied(20, 23, 28, 245) });
        painter.rect_stroke(cr, 13.0, Stroke::new(1.0, crate::style::ACCENT.gamma_multiply(0.6)), StrokeKind::Inside);
        let (ctext, ctip) = match &ring.center {
            Some(c) => (c.label.clone(), c.title.clone()),
            None if self.stack.len() > 1 => ("<".to_string(), "Back (right-click, Backspace)".to_string()),
            None => ("X".to_string(), "Close (Esc)".to_string()),
        };
        painter.text(self.at, Align2::CENTER_CENTER, ctext, egui::FontId::proportional(13.0), crate::style::TEXT);
        if hot {
            painter.text(cr.center_bottom() + Vec2::new(0.0, 12.0), Align2::CENTER_TOP, ctip, egui::FontId::proportional(11.0), crate::style::TEXT_DIM);
        }
        if !ring.title.is_empty() {
            let top = self.at.y - Self::radius(ring.items.len()) - 34.0;
            painter.text(Pos2::new(self.at.x, top), Align2::CENTER_CENTER, &ring.title, egui::FontId::proportional(12.0), crate::style::TEXT);
        }
    }

    /// Number keys, Backspace and Enter/0 for this frame.
    pub fn keys(&mut self, input: &egui::InputState) -> Outcome<A> {
        for (k, key) in KEYS.iter().enumerate() {
            if input.key_pressed(*key) && k < self.top().items.len() {
                return self.pick_index(k);
            }
        }
        if input.key_pressed(egui::Key::Backspace) {
            return self.back();
        }
        if input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Num0) {
            return self.press_center();
        }
        Outcome::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearings_round_trip() {
        for (name, b) in COMPASS {
            let h = heading_of_bearing(b);
            assert!((bearing_of_heading(h) - b).abs() < 0.01, "{name}");
            assert_eq!(compass_name(bearing_of_heading(h)), name);
        }
        // north is up the screen (negative y), east is right
        assert!((heading_of_bearing(0.0) + std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        assert!(heading_of_bearing(90.0).abs() < 1e-5);
    }

    #[test]
    fn drill_down_and_back() {
        let leaf = |v: u8| Node::leaf(v.to_string(), Color32::WHITE, v);
        let root = Ring::new("root", vec![Node::sub("a", Color32::WHITE, Ring::new("kids", vec![leaf(1), leaf(2)])), leaf(9)]);
        let mut m = Menu::new(Pos2::ZERO, root);
        assert!(matches!(m.pick_index(0), Outcome::Stay));
        assert_eq!(m.top().title, "kids");
        assert!(matches!(m.pick_index(1), Outcome::Act(2)));
        assert!(matches!(m.back(), Outcome::Stay));
        assert_eq!(m.top().title, "root");
        assert!(matches!(m.back(), Outcome::Close));
    }
}
