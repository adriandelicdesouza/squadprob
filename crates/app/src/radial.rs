//! Nested radial (pie) menus, ported from v1's radial.ts.
//!
//! A menu is a stack of rings. Picking an item with children drills into
//! them; a leaf item returns its action. The centre button goes back a level
//! (or closes at the top), or runs the ring's own centre item when it has one.

use egui::{Align2, Color32, Pos2, Rect, Stroke, StrokeKind, Vec2};

/// Item pill height, the space kept between pills, and the ring's radius bounds.
const ITEM_H: f32 = 26.0;
const GAP: f32 = 6.0;
const MIN_R: f32 = 60.0;
const MAX_R: f32 = 230.0;

fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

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
    /// Pinned to the bottom of the ring on screen (Delete, Remove), whatever the view's turn.
    pub bottom: bool,
    pub kids: Option<Ring<A>>,
    pub act: Option<A>,
}

impl<A: Clone> Node<A> {
    pub fn leaf(label: impl Into<String>, color: Color32, act: A) -> Self {
        let label = label.into();
        Node { title: label.clone(), label, color, angle: None, bottom: false, kids: None, act: Some(act) }
    }
    pub fn sub(label: impl Into<String>, color: Color32, kids: Ring<A>) -> Self {
        let label = label.into();
        Node { title: label.clone(), label, color, angle: None, bottom: false, kids: Some(kids), act: None }
    }
    pub fn titled(mut self, t: impl Into<String>) -> Self {
        self.title = t.into();
        self
    }
    pub fn at(mut self, deg: f32) -> Self {
        self.angle = Some(deg);
        self
    }
    /// Keep this item at the bottom of the ring (destructive actions), apart from the rest.
    pub fn at_bottom(mut self) -> Self {
        self.bottom = true;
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

    /// Screen angle (degrees clockwise from up) of each item. Fixed-angle items (the compass)
    /// keep theirs, turned with the view; bottom items sit at 180; the rest share the other
    /// slots evenly, the first nearest the top, going clockwise.
    fn angles(ring: &Ring<A>, turn: f32) -> Vec<f32> {
        let free: Vec<usize> = (0..ring.items.len()).filter(|&i| ring.items[i].angle.is_none() && !ring.items[i].bottom).collect();
        let pinned = ring.items.iter().filter(|n| n.bottom).count();
        let mut out = vec![0.0; ring.items.len()];
        for (i, n) in ring.items.iter().enumerate() {
            if let Some(a) = n.angle {
                out[i] = a + turn;
            }
        }
        // bottom items fan out around 180 one slot apart
        let slots = free.len() + pinned;
        let step = 360.0 / slots.max(1) as f32;
        let mut k = 0;
        for (i, n) in ring.items.iter().enumerate() {
            if n.bottom {
                out[i] = 180.0 + (k as f32 - (pinned as f32 - 1.0) * 0.5) * step;
                k += 1;
            }
        }
        if pinned == 0 {
            for (j, &i) in free.iter().enumerate() {
                out[i] = step * j as f32;
            }
        } else {
            // the slots not taken by the bottom fan, sorted clockwise from the top
            let fan = (pinned as f32 - 1.0) * 0.5 * step;
            let mut free_slots: Vec<f32> = (0..slots).map(|m| ((180.0 + fan + step * (m as f32 + 1.0)) * 100.0).round().rem_euclid(36000.0) / 100.0).take(free.len()).collect();
            free_slots.sort_by(|a, b| a.total_cmp(b));
            for (j, &i) in free.iter().enumerate() {
                out[i] = free_slots[j];
            }
        }
        out
    }

    /// Pill size for an item: label, plus the number-key badge and the drill-in arrow.
    fn item_size(ring: &Ring<A>, i: usize) -> Vec2 {
        let node = &ring.items[i];
        let mut w = node.label.chars().count() as f32 * 7.0 + 24.0;
        if Self::badge(ring, i).is_some() {
            w += 16.0;
        }
        if node.kids.is_some() {
            w += 12.0;
        }
        Vec2::new(w.max(56.0), ITEM_H)
    }

    /// The number key shown on an item: 1-9, left out for numeric items (they show their value).
    fn badge(ring: &Ring<A>, i: usize) -> Option<usize> {
        (i < 9 && !ring.items[i].label.chars().all(|c| c.is_ascii_digit())).then_some(i + 1)
    }

    /// The smallest radius at which no two items (nor an item and the centre button) overlap.
    fn layout(&self) -> (f32, Vec<f32>) {
        let ring = self.top();
        let angles = Self::angles(ring, self.turn);
        let sizes: Vec<Vec2> = (0..ring.items.len()).map(|i| Self::item_size(ring, i)).collect();
        let rects = |r: f32| -> Vec<Rect> {
            angles
                .iter()
                .zip(&sizes)
                .map(|(deg, s)| {
                    let a = deg.to_radians();
                    Rect::from_center_size(Pos2::new(a.sin() * r, -a.cos() * r), *s + Vec2::splat(GAP))
                })
                .collect()
        };
        let centre = Rect::from_center_size(Pos2::ZERO, Vec2::new(44.0, 26.0) + Vec2::splat(GAP));
        let mut r = MIN_R;
        while r < MAX_R {
            let rs = rects(r);
            let clash = rs.iter().enumerate().any(|(i, a)| a.intersects(centre) || rs[i + 1..].iter().any(|b| a.intersects(*b)));
            if !clash {
                break;
            }
            r += 4.0;
        }
        (r, angles)
    }

    /// Centre of item `i` and its hit box.
    fn item_geom(&self, i: usize) -> (Pos2, Rect) {
        let (r, angles) = self.layout();
        self.geom_at(r, &angles, i)
    }

    fn geom_at(&self, r: f32, angles: &[f32], i: usize) -> (Pos2, Rect) {
        let a = angles[i].to_radians();
        let c = self.at + Vec2::new(a.sin(), -a.cos()) * r;
        (c, Rect::from_center_size(c, Self::item_size(self.top(), i)))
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
        use crate::style::{ACCENT, TEXT, TEXT_DIM};
        let ring = self.top();
        let (radius, angles) = self.layout();
        painter.circle_filled(self.at, 4.0, ACCENT);
        let font = egui::FontId::proportional(12.0);
        let mut hot_title: Option<&str> = None;
        for (i, node) in ring.items.iter().enumerate() {
            let (c, r) = self.geom_at(radius, &angles, i);
            let hot = hover.is_some_and(|h| r.contains(h));
            if hot {
                hot_title = Some(&node.title);
            }
            // sub-menus are tinted with their colour, leaves stay dark: the drill-ins stand out
            let base = if node.kids.is_some() { blend(Color32::from_rgb(20, 23, 28), node.color, 0.22) } else { Color32::from_rgb(20, 23, 28) };
            let fill = if hot { node.color.gamma_multiply(0.6) } else { base.gamma_multiply(0.94) };
            painter.rect_filled(r, ITEM_H * 0.5, fill);
            painter.rect_stroke(r, ITEM_H * 0.5, Stroke::new(if hot { 2.0 } else { 1.5 }, node.color), StrokeKind::Inside);
            let mut left = r.left() + 10.0;
            if let Some(k) = Self::badge(ring, i) {
                let bc = Pos2::new(r.left() + 13.0, c.y);
                painter.circle_filled(bc, 7.5, Color32::from_rgba_unmultiplied(255, 255, 255, if hot { 60 } else { 28 }));
                painter.text(bc, Align2::CENTER_CENTER, k.to_string(), egui::FontId::proportional(10.0), TEXT_DIM);
                left += 16.0;
            }
            let right = if node.kids.is_some() {
                painter.text(Pos2::new(r.right() - 10.0, c.y), Align2::CENTER_CENTER, "›", egui::FontId::proportional(15.0), node.color.gamma_multiply(1.3));
                r.right() - 18.0
            } else {
                r.right() - 10.0
            };
            painter.text(Pos2::new((left + right) * 0.5, c.y), Align2::CENTER_CENTER, &node.label, font.clone(), TEXT);
        }
        let cr = self.center_rect();
        let hot = hover.is_some_and(|h| cr.contains(h));
        painter.rect_filled(cr, 13.0, if hot { Color32::from_rgb(60, 66, 76) } else { Color32::from_rgba_unmultiplied(20, 23, 28, 245) });
        painter.rect_stroke(cr, 13.0, Stroke::new(1.0, ACCENT.gamma_multiply(0.6)), StrokeKind::Inside);
        let (ctext, ctip) = match &ring.center {
            Some(c) => (c.label.clone(), c.title.clone()),
            None if self.stack.len() > 1 => ("<".to_string(), "Back (right-click, Backspace)".to_string()),
            None => ("X".to_string(), "Close (Esc)".to_string()),
        };
        painter.text(self.at, Align2::CENTER_CENTER, ctext, egui::FontId::proportional(13.0), TEXT);
        // the item under the pointer explains itself under the ring
        let tip = if hot { Some(ctip.as_str()) } else { hot_title.filter(|t| !t.is_empty()) };
        if let Some(t) = tip {
            let at = Pos2::new(self.at.x, self.at.y + radius + ITEM_H * 0.5 + 12.0);
            let g = painter.layout_no_wrap(t.to_string(), egui::FontId::proportional(11.5), TEXT);
            let bg = Rect::from_center_size(at + Vec2::new(0.0, g.size().y * 0.5), g.size() + Vec2::new(14.0, 6.0));
            painter.rect_filled(bg, 4.0, Color32::from_rgba_unmultiplied(10, 12, 15, 230));
            painter.galley(bg.center() - g.size() * 0.5, g, TEXT);
        }
        // where you are: the path down from the top ring (dim), then this ring's title
        let top = self.at.y - radius - ITEM_H * 0.5 - 12.0;
        if !ring.title.is_empty() {
            painter.text(Pos2::new(self.at.x, top), Align2::CENTER_BOTTOM, &ring.title, egui::FontId::proportional(13.5), TEXT);
        }
        let path: Vec<&str> = self.stack[..self.stack.len() - 1].iter().map(|r| r.title.as_str()).filter(|t| !t.is_empty()).collect();
        if !path.is_empty() {
            let y = if ring.title.is_empty() { top } else { top - 17.0 };
            painter.text(Pos2::new(self.at.x, y), Align2::CENTER_BOTTOM, format!("{} ›", path.join(" › ")), egui::FontId::proportional(11.0), TEXT_DIM.gamma_multiply(0.8));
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

    #[test]
    fn items_never_overlap_and_delete_sits_at_the_bottom() {
        let leaf = |l: &str| Node::leaf(l, Color32::WHITE, 0u8);
        let labels = ["Seen", "Heard", "Vehicle", "FOB", "Lost", "Cleared", "Death", "Friendly"];
        let mut items: Vec<Node<u8>> = labels.iter().map(|l| leaf(l)).collect();
        items.push(leaf("A much longer label than the rest").at_bottom());
        let m = Menu::new(Pos2::new(400.0, 400.0), Ring::new("", items));
        let n = m.top().items.len();
        let rects: Vec<Rect> = (0..n).map(|i| m.item_geom(i).1).collect();
        for i in 0..n {
            assert!(!rects[i].intersects(m.center_rect()), "item {i} covers the centre");
            for j in i + 1..n {
                assert!(!rects[i].intersects(rects[j]), "items {i} and {j} overlap");
            }
        }
        let (c, _) = m.item_geom(n - 1);
        assert!((c.x - 400.0).abs() < 0.5 && c.y > 400.0, "bottom item at {c:?}");
        // the first item is the one nearest the top
        let (first, _) = m.item_geom(0);
        assert!(first.y < 400.0 && (0..n - 1).all(|i| m.item_geom(i).0.y >= first.y - 0.5));
    }
}
