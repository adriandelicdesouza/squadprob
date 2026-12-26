//! The armor and anti-tank card (`squadprob_core::armor`): pick a weapon, a target and the impact
//! angle, and read off whether it goes through, against each face of the vehicle.
//!
//! The weapon and target buttons open a pick list beside them, as everywhere in the app: the current
//! row highlighted, 1-9 or a click picks, Esc or a click outside closes. Each list has two pages (a
//! tab at the top), so no page has more than 9 rows.

use crate::style;
use egui::{Align2, Color32, FontId, Key, RichText, Sense, Stroke, Vec2};
use squadprob_core::armor::{hit, table, Aspect, Hit, Target, Verdict, Weapon};

const NUM_KEYS: [Key; 9] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
const ROW_W: f32 = 190.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    Weapon,
    Target,
}

pub struct ArmorCard {
    pub weapon: Weapon,
    pub target: Target,
    pub aspect: Aspect,
    /// Degrees off square, 0 to 75.
    pub angle: f32,
    open: Option<Open>,
    /// The page of the open list.
    page: usize,
    /// Where the open list's button was drawn.
    anchor: egui::Rect,
}

impl Default for ArmorCard {
    fn default() -> Self {
        ArmorCard {
            weapon: Weapon::At4,
            target: Target::Bmp2,
            aspect: Aspect::Side,
            angle: 0.0,
            open: None,
            page: 0,
            anchor: egui::Rect::NOTHING,
        }
    }
}

/// The page a weapon or target sits on.
fn page_of<T: PartialEq + Copy>(groups: &[(&str, &[T])], v: T) -> usize {
    groups.iter().position(|g| g.1.contains(&v)).unwrap_or(0)
}

/// The row a number key (1-9) picks on a page.
fn by_number<T: Copy>(rows: &[T], n: usize) -> Option<T> {
    n.checked_sub(1).and_then(|i| rows.get(i).copied())
}

pub fn verdict_color(v: Verdict) -> Color32 {
    match v {
        Verdict::Penetrates => style::CLEARED,
        Verdict::Marginal => style::ACTIVE,
        Verdict::Stopped | Verdict::Ricochet => style::DANGER,
    }
}

/// The working under the badge: "420 mm vs 18 mm at 60° = 36 mm".
pub fn working(h: &Hit) -> String {
    let mut t = if h.top {
        format!("{:.0} mm vs {:.0} mm roof", h.pen_mm, h.armor_mm)
    } else if h.angle_deg > 0.5 {
        format!("{:.0} mm vs {:.0} mm at {:.0}° = {:.0} mm", h.pen_mm, h.armor_mm, h.angle_deg, h.effective_mm)
    } else {
        format!("{:.0} mm vs {:.0} mm", h.pen_mm, h.armor_mm)
    };
    if h.era {
        t.push_str(", ERA counted");
    }
    t
}

impl ArmorCard {
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        ui.label(RichText::new("Armor and AT reference").strong().color(style::TEXT));
        egui::Grid::new("armor-pickers").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label(RichText::new("Weapon").color(style::TEXT_DIM));
            let r = ui.add(egui::Button::new(self.weapon.name()).selected(self.open == Some(Open::Weapon)).min_size(Vec2::new(150.0, 0.0)));
            if r.clicked() {
                self.toggle(Open::Weapon, page_of(&Weapon::GROUPS, self.weapon), r.rect);
            }
            ui.end_row();
            ui.label(RichText::new("Target").color(style::TEXT_DIM));
            let label = format!("{} ({})", self.target.name(), self.target.spec().class.label());
            let r = ui.add(egui::Button::new(label).selected(self.open == Some(Open::Target)).min_size(Vec2::new(150.0, 0.0)));
            if r.clicked() {
                self.toggle(Open::Target, page_of(&Target::GROUPS, self.target), r.rect);
            }
            ui.end_row();
            ui.label(RichText::new("Angle").color(style::TEXT_DIM));
            ui.add(egui::Slider::new(&mut self.angle, 0.0..=75.0).step_by(1.0).suffix("°"))
                .on_hover_text("Degrees off square to the plate. 0 is a straight-on hit.");
            ui.end_row();
        });
        let top = self.weapon.spec().kind == squadprob_core::armor::Kind::TopAttack;
        ui.horizontal(|ui| {
            for a in Aspect::ALL {
                let r = ui.add_enabled(!top, egui::Button::new(a.label()).selected(self.aspect == a));
                if r.on_disabled_hover_text("A top attack comes down through the roof from any side").clicked() {
                    self.aspect = a;
                }
            }
        });
        let h = hit(self.weapon, self.target, self.aspect, self.angle);
        badge(ui, &h);
        ui.label(RichText::new(working(&h)).size(11.0).color(style::TEXT_DIM));
        aspect_table(ui, self.weapon, self.target, self.angle, self.aspect);
        let t = self.target.spec();
        ui.label(RichText::new("Weak spots").size(11.0).color(style::TEXT_DIM));
        for w in t.weak {
            ui.label(RichText::new(format!("- {w}")).size(11.0).color(style::TEXT));
        }
        ui.label(
            RichText::new("Estimates from real-world figures, not the game's own values.")
                .size(10.0)
                .italics()
                .color(style::TEXT_DIM),
        )
        .on_hover_text(format!("{}\n{}", self.weapon.spec().source, t.source));
        self.list_ui(ui.ctx());
    }

    fn toggle(&mut self, which: Open, page: usize, anchor: egui::Rect) {
        if self.open == Some(which) {
            self.open = None;
        } else {
            self.open = Some(which);
            self.page = page;
            self.anchor = anchor;
        }
    }

    /// Pick row `n` (1-9) on the open list's page. True when something was picked.
    fn pick_number(&mut self, n: usize) -> bool {
        match self.open {
            Some(Open::Weapon) => {
                if let Some(w) = by_number(Weapon::GROUPS[self.page].1, n) {
                    self.weapon = w;
                    self.open = None;
                    return true;
                }
            }
            Some(Open::Target) => {
                if let Some(t) = by_number(Target::GROUPS[self.page].1, n) {
                    self.target = t;
                    self.open = None;
                    return true;
                }
            }
            None => {}
        }
        false
    }

    fn list_ui(&mut self, ctx: &egui::Context) {
        let Some(which) = self.open else { return };
        let (titles, rows): ([&str; 2], Vec<(&str, bool)>) = match which {
            Open::Weapon => (
                Weapon::GROUPS.map(|g| g.0),
                Weapon::GROUPS[self.page].1.iter().map(|w| (w.name(), *w == self.weapon)).collect(),
            ),
            Open::Target => (
                Target::GROUPS.map(|g| g.0),
                Target::GROUPS[self.page].1.iter().map(|t| (t.name(), *t == self.target)).collect(),
            ),
        };
        let mut pick = None;
        let mut page = self.page;
        let area = egui::Area::new(egui::Id::new(("armor-list", which as u8)))
            .order(egui::Order::Foreground)
            .fixed_pos(self.anchor.right_top() + Vec2::new(6.0, 0.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_premultiplied(17, 17, 17, 245))
                    .stroke(Stroke::new(1.0, Color32::from_white_alpha(28)))
                    .corner_radius(3.0)
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
                        ui.horizontal(|ui| {
                            for (i, t) in titles.iter().enumerate() {
                                if ui.selectable_label(page == i, RichText::new(*t).size(11.0)).clicked() {
                                    page = i;
                                }
                            }
                        });
                        for (i, (label, cur)) in rows.iter().enumerate() {
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ROW_W, 24.0), Sense::click());
                            let pt = ui.painter();
                            let fill = if *cur {
                                style::ACCENT
                            } else if resp.hovered() {
                                Color32::from_rgb(52, 52, 54)
                            } else {
                                Color32::TRANSPARENT
                            };
                            pt.rect_filled(rect, 3.0, fill);
                            pt.text(rect.left_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, *label, FontId::proportional(12.5), style::TEXT);
                            pt.text(rect.right_center() - Vec2::new(6.0, 0.0), Align2::RIGHT_CENTER, (i + 1).to_string(), FontId::monospace(11.0), style::TEXT_DIM);
                            if resp.clicked() {
                                pick = Some(i + 1);
                            }
                        }
                    });
            })
            .response;
        self.page = page;
        if !ctx.egui_wants_keyboard_input() {
            ctx.input(|i| {
                for (k, key) in NUM_KEYS.iter().enumerate() {
                    if i.key_pressed(*key) && !i.modifiers.any() {
                        pick = Some(k + 1);
                    }
                }
            });
        }
        if let Some(n) = pick {
            self.pick_number(n);
            return;
        }
        let outside = ctx.input(|i| {
            i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !area.rect.contains(q) && !self.anchor.contains(q))
        });
        if outside || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.open = None;
        }
    }
}

/// The verdict as a coloured badge with the chance beside it.
fn badge(ui: &mut egui::Ui, h: &Hit) {
    let col = verdict_color(h.verdict);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().clamp(200.0, 320.0), 30.0), Sense::hover());
    let pt = ui.painter();
    pt.rect_filled(rect, 4.0, col.gamma_multiply(0.25));
    pt.rect_stroke(rect, 4.0, Stroke::new(1.5, col), egui::StrokeKind::Inside);
    pt.text(rect.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, h.verdict.label(), FontId::proportional(15.0), style::TEXT);
    pt.text(
        rect.right_center() - Vec2::new(10.0, 0.0),
        Align2::RIGHT_CENTER,
        format!("{:.0}%", h.chance * 100.0),
        FontId::proportional(15.0),
        col,
    );
}

fn aspect_table(ui: &mut egui::Ui, weapon: Weapon, target: Target, angle: f32, cur: Aspect) {
    let dim = |s: &str| RichText::new(s).size(10.5).color(style::TEXT_DIM);
    egui::Grid::new("armor-aspects").num_columns(4).spacing([10.0, 2.0]).striped(true).show(ui, |ui| {
        for h in ["Face", "Armor", "Along shot", "Result"] {
            ui.label(dim(h));
        }
        ui.end_row();
        for h in table(weapon, target, angle) {
            let name = RichText::new(h.aspect.label()).size(11.0);
            ui.label(if h.aspect == cur { name.strong().color(style::TEXT) } else { name.color(style::TEXT_DIM) });
            ui.label(RichText::new(format!("{:.0} mm", h.armor_mm)).size(11.0));
            ui.label(RichText::new(format!("{:.0} mm", h.effective_mm)).size(11.0));
            ui.label(RichText::new(format!("{} {:.0}%", h.verdict.label(), h.chance * 100.0)).size(11.0).color(verdict_color(h.verdict)));
            ui.end_row();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_keys_pick_on_the_open_page() {
        let mut c = ArmorCard::default();
        assert!(!c.pick_number(1), "nothing open");
        c.toggle(Open::Weapon, 1, egui::Rect::NOTHING);
        // page 2 is TOW, Kornet, 30 mm, 120 mm, 125 mm
        assert!(!c.pick_number(9), "no ninth row there");
        assert_eq!(c.open, Some(Open::Weapon));
        assert!(c.pick_number(2));
        assert_eq!((c.weapon, c.open), (Weapon::Kornet, None));
        c.toggle(Open::Target, page_of(&Target::GROUPS, c.target), egui::Rect::NOTHING);
        assert_eq!(c.page, 1, "the BMP-2 is on the heavy page");
        assert!(c.pick_number(4));
        assert_eq!(c.target, Target::Abrams);
        // the same button again closes its list
        c.toggle(Open::Target, 1, egui::Rect::NOTHING);
        c.toggle(Open::Target, 1, egui::Rect::NOTHING);
        assert_eq!(c.open, None);
    }

    #[test]
    fn helpers() {
        assert_eq!(by_number(&[5, 6, 7], 0), None);
        assert_eq!(by_number(&[5, 6, 7], 3), Some(7));
        assert_eq!(page_of(&Weapon::GROUPS, Weapon::Nlaw), 0);
        assert_eq!(page_of(&Weapon::GROUPS, Weapon::Apfsds125), 1);
        assert_eq!(verdict_color(Verdict::Penetrates), style::CLEARED);
        let h = hit(Weapon::M72Law, Target::Bradley, Aspect::Side, 60.0);
        assert_eq!(working(&h), "300 mm vs 45 mm at 60° = 90 mm");
        let h = hit(Weapon::Rpg7Heat, Target::T72b3, Aspect::Front, 0.0);
        assert_eq!(working(&h), "250 mm vs 600 mm, ERA counted");
        assert_eq!(working(&hit(Weapon::Nlaw, Target::Abrams, Aspect::Rear, 30.0)), "500 mm vs 40 mm roof");
    }

    #[test]
    fn card_draws_with_a_list_open() {
        let ctx = egui::Context::default();
        let mut c = ArmorCard::default();
        for open in [None, Some(Open::Weapon), Some(Open::Target)] {
            c.open = open;
            ctx.run_ui(Default::default(), |ui| { c.ui(ui); }).textures_delta.clear();
        }
        // nothing was pressed, so the list stays open
        assert_eq!(c.open, Some(Open::Target));
    }
}
