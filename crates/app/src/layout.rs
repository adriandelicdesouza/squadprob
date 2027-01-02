//! The map-first layout (#175): the map fills the window and everything else floats over it.
//! Top left: the match chip and the tabs, each opening one panel. Bottom centre: the mark bar.
//! Right: the details of the selected mark, beside the tool column. Ctrl+K: find anything.

use super::*;
use crate::store::{HeatPalette, Lens, SupplyView};
use crate::style::card;

/// What the panel under the top bar shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Tab {
    Contacts,
    Flags,
    Losses,
    Plan,
    Intel,
    View,
    Settings,
}

impl Tab {
    pub(super) const ALL: [Tab; 7] = [Tab::Contacts, Tab::Flags, Tab::Losses, Tab::Plan, Tab::Intel, Tab::View, Tab::Settings];
    pub(super) fn label(self) -> &'static str {
        match self {
            Tab::Contacts => "Contacts",
            Tab::Flags => "Flags",
            Tab::Losses => "Losses",
            Tab::Plan => "Plan",
            Tab::Intel => "Intel",
            Tab::View => "View",
            Tab::Settings => "Settings",
        }
    }
}

pub(super) const GAP: f32 = 12.0;
/// Height of the top bar and of the mark bar.
const BAR_H: f32 = 44.0;
const PANEL_W: f32 = 320.0;
const DETAILS_W: f32 = 290.0;
/// Room for the 3D view's list of controls in the bottom left corner.
const HELP_H: f32 = 104.0;
/// Below this width the heat legend moves under the top bar and the bars drop their words.
const NARROW: f32 = 1100.0;

/// The open find box.
#[derive(Debug, Default)]
pub(super) struct Find {
    query: String,
    sel: usize,
    /// Drawn at least once, so the key that opened it isn't read again.
    shown: bool,
    /// Where the box was drawn last frame.
    rect: Option<Rect>,
}

/// Height of one row in the find box's list, with the gap under it.
const FIND_ROW: f32 = 27.0;

/// Height of the find box's list for `hits` rows: every row up to `max_h`, at least a few rows' worth
/// while there are any, and nothing when there are none. It depends only on the count, so the box
/// grows straight back once a query that matched nothing is cleared (#425).
fn find_list_height(hits: usize, max_h: f32) -> f32 {
    if hits == 0 {
        return 0.0;
    }
    (hits as f32 * FIND_ROW).clamp((3.0 * FIND_ROW).min(max_h), max_h)
}

/// What a find result does.
#[derive(Debug, Clone, PartialEq)]
enum Do {
    Goto(f32, f32),
    Mark(MarkId),
    Place(MarkKind, Option<FriendlyKind>),
    Style(usize),
    Heat(HeatMode),
    Palette(HeatPalette),
    Supply(SupplyView),
    ToggleExp(&'static str),
    /// Open the Explain inspector on the cell under the cursor (#442).
    Inspect,
    /// How both sides roll out on the rollout map (#419): 0 wheeled, 1 tracked, 2 on foot.
    RolloutMode(u8),
    /// Mark this match as a test, or count it again (#427).
    TestMatch,
    Callout(squadprob_core::sitrep::ParsedCallout),
    Zen,
    /// Switch to a Tactical Lens (#446).
    Lens(Lens),
    /// Put the active Lens's bundle back.
    ResetLens,
    /// Drop the Lens, keep the overlays as they are.
    ClearLens,
    Act(Action),
    Tab(Tab),
    PinVehicles,
    Mortar,
    Fit,
    Export,
    Back,
}

#[derive(Debug, Clone)]
struct Entry {
    label: String,
    hint: String,
    act: Do,
}

/// How well `label` answers `query` (lower is better), or None. Every word typed must appear;
/// words that start a word of the label beat ones found inside it.
fn score(query: &str, label: &str) -> Option<usize> {
    let l = label.to_lowercase();
    let mut s = 0;
    for w in query.to_lowercase().split_whitespace() {
        let at = l.find(w)?;
        let starts = l.split(|c: char| !c.is_alphanumeric()).any(|p| p.starts_with(w));
        s += if l.starts_with(w) { 0 } else if starts { 10 } else { 100 } + at.min(9);
    }
    Some(s)
}

/// The middle of a typed grid square ("C2") or keypad ("C2-4"), in metres: `style::grid_ref` backwards.
fn parse_grid(s: &str) -> Option<(f32, f32)> {
    let s = s.trim().to_uppercase();
    let split = s.find(|c: char| c.is_ascii_digit())?;
    let (letters, rest) = s.split_at(split);
    if letters.is_empty() || letters.len() > 2 || !letters.chars().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    let col = letters.bytes().fold(0usize, |a, b| a * 26 + (b - b'A') as usize + 1) - 1;
    let mut parts = rest.split('-');
    let row = parts.next()?;
    let digit = |p: Option<&str>| -> Option<Option<usize>> {
        match p {
            None => Some(None),
            Some(k) => Some(Some(k.parse::<usize>().ok().filter(|k| (1..=9).contains(k))?)),
        }
    };
    let key = digit(parts.next())?;
    let sub = if key.is_some() { digit(parts.next())? } else { None };
    if parts.next().is_some() {
        return None;
    }
    let row = row.parse::<usize>().ok().filter(|r| (1..=99).contains(r))? - 1;
    let (mut dx, mut dy) = (150.0, 150.0);
    if let Some(k) = key {
        dx = ((k - 1) % 3) as f32 * 100.0 + 50.0;
        dy = (2 - (k - 1) / 3) as f32 * 100.0 + 50.0;
        if let Some(u) = sub {
            let t = 100.0 / 3.0;
            dx += ((u - 1) % 3) as f32 * t - t;
            dy += (1 - ((u - 1) / 3) as i32) as f32 * t;
        }
    }
    Some((col as f32 * 300.0 + dx, row as f32 * 300.0 + dy))
}

/// The callout syntax guide under the find box's input (#431): what the typed callout reads as so far,
/// what to type next, a whole example, and why it can't be placed when it can't. A short tip when the
/// box is empty.
fn callout_guide(ui: &mut egui::Ui, hint: Option<&squadprob_core::sitrep::CalloutHint>) {
    ui.spacing_mut().item_spacing.y = 1.0;
    let small = |t: String, c: Color32| RichText::new(t).size(11.0).color(c);
    let Some(h) = hint else {
        ui.label(small("Tip: type a callout such as \"btr C4-5 x2 nw\", or a bearing from an ally such as \"s2 110 400m btr\", and press Enter".into(), style::TEXT_DIM));
        return;
    };
    ui.horizontal_wrapped(|ui| {
        if !h.recognized.is_empty() {
            ui.label(small(h.recognized.clone(), if h.ready { style::CLEARED } else { style::TEXT }));
            ui.label(small("·".into(), style::TEXT_DIM));
        }
        ui.label(small(format!("Next: {}", h.next_tokens), style::TEXT_DIM));
    });
    ui.label(RichText::new(format!("e.g. {}", h.example)).size(11.0).monospace().color(style::TEXT_DIM));
    if let Some(e) = &h.error {
        ui.label(small(e.clone(), style::ENEMY_TEXT));
    }
}

/// The drawer's title row (#447): name, dock side, collapse and close. Plain buttons, so a collapsed drawer
/// is only this row and takes clicks nowhere else.
fn drawer_header(ui: &mut egui::Ui, title: &str, right: bool, collapsed: bool, flip: &mut bool, fold: &mut bool, close: &mut bool) {
    ui.horizontal(|ui| {
        ui.label(style::header(title));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let b = |t: &str| egui::Button::new(RichText::new(t).size(12.0).color(style::TEXT_DIM)).fill(Color32::TRANSPARENT).min_size(Vec2::new(22.0, 20.0));
            *close |= ui.add(b("×")).on_hover_text("Close the drawer").clicked();
            *fold |= ui.add(b(if collapsed { "+" } else { "-" })).on_hover_text(if collapsed { "Expand the drawer" } else { "Collapse to its title" }).clicked();
            *flip |= ui.add(b(if right { "‹" } else { "›" })).on_hover_text(if right { "Dock on the left" } else { "Dock on the right" }).clicked();
        });
    });
    if !collapsed {
        ui.separator();
    }
}

impl Live {
    /// Where things drawn on the map start, clear of the top bar.
    pub(super) fn chrome_top(&self, rect: Rect) -> f32 {
        rect.top() + GAP + BAR_H + 8.0
    }

    /// Likewise for the left edge, clear of the open panel.
    pub(super) fn chrome_left(&self, rect: Rect) -> f32 {
        rect.left() + if !self.exp.zen_mode && self.tab.is_some() && !self.drawer_right && !self.drawer_collapsed { GAP + PANEL_W + 8.0 } else { 3.0 }
    }

    /// Everything that floats over the map.
    pub(super) fn chrome(&mut self, ctx: &egui::Context, settings: &mut Settings, keymap: &Keymap, sync: &crate::net::SyncStatus, settings_ui: &mut dyn FnMut(&mut egui::Ui)) -> LiveEvent {
        if !self.map_rect.is_positive() {
            return LiveEvent::None;
        }
        if std::mem::take(&mut self.outcomes_open) {
            self.tab = Some(Tab::Losses);
        }
        let mut ev = self.top_bar(ctx, settings, keymap, sync);
        if !self.exp.zen_mode {
            self.tab_panel(ctx, settings, settings_ui);
            self.mark_bar(ctx, keymap);
        }
        self.vehicles_card(ctx, settings);
        self.forecast_hud(ctx, settings);
        crate::tactics_ui::commander_hud_card(ctx, self.map_rect, &self.session.state.commander, self.session.my_team, self.view_t, &mut settings.pin_commander_hud);
        if !self.exp.zen_mode {
            if self.tool == Tool::Route {
                self.route_card(ctx, settings);
            } else {
                self.details_card(ctx);
            }
        }
        let e = self.find_box(ctx, settings, keymap);
        if !matches!(e, LiveEvent::None) {
            ev = e;
        }
        ev
    }

    fn top_bar(&mut self, ctx: &egui::Context, settings: &mut Settings, keymap: &Keymap, sync: &crate::net::SyncStatus) -> LiveEvent {
        let mut ev = LiveEvent::None;
        let rect = self.map_rect;
        let narrow = rect.width() < NARROW;
        egui::Area::new(egui::Id::unique("top-bar")).order(egui::Order::Middle).fixed_pos(rect.min + Vec2::splat(GAP)).show(ctx, |ui| {
            card().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(BAR_H);
                    if ui.button("‹").on_hover_text("New match").clicked() {
                        ev = LiveEvent::BackToPicker;
                    }
                    let (mine, theirs) = (self.session.my_team, self.session.enemy_team());
                    let full = |t: u8| self.session.unit_of(t).map(|id| unit_label(&self.units, id)).unwrap_or_else(|| "Layer default".into());
                    let short = |t: u8| self.session.unit_of(t).and_then(|id| self.units.get(id)).and_then(|u| u.faction.clone()).unwrap_or_else(|| if t == mine { "Us".into() } else { "Enemy".into() });
                    let who = ui
                        .vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add_space(5.0);
                            ui.label(RichText::new(&self.data.layer.name).size(14.0).strong());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                ui.label(RichText::new(short(mine)).size(11.5).color(style::FRIEND_TEXT));
                                ui.label(RichText::new("vs").size(11.0).color(style::TEXT_DIM));
                                ui.label(RichText::new(short(theirs)).size(11.5).color(style::ENEMY_TEXT));
                            });
                        })
                        .response;
                    who.on_hover_text(format!("You: {}\nEnemy: {}", full(mine), full(theirs)));
                    let (dot, tip) = match (sync.online, sync.pending) {
                        (Some(true), 0) => (style::CLEARED, "Synced to the homeserver".to_string()),
                        (Some(false), n) => (style::ENEMY, format!("Offline, {n} waiting: {}", sync.last_error.clone().unwrap_or_default())),
                        (_, n) if n > 0 => (style::ACTIVE, format!("{n} waiting to sync")),
                        _ => (style::TEXT_DIM, "Not synced yet".to_string()),
                    };
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, dot);
                    resp.on_hover_text(tip);
                    ui.separator();
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let tab_name = self.tab.map_or("Drawers", |t| t.label());
                    let r = ui.add(egui::Button::new(RichText::new(format!("{tab_name} ›")).size(13.0).color(if self.tab.is_some() { style::TEXT } else { style::TEXT_DIM })).fill(if self.tab.is_some() { style::ACCENT } else { Color32::TRANSPARENT }).min_size(Vec2::new(0.0, 28.0)));
                    self.picker_anchor[Picker::Panels as usize] = r.rect;
                    if r.on_hover_text("Open a drawer: contacts, flags, losses, plan, intel, view or settings").clicked() {
                        self.toggle_picker(Picker::Panels);
                    }
                    let lens_name = settings.lens.map_or("Lens", |l| l.label());
                    let r = ui.add(egui::Button::new(RichText::new(format!("{lens_name} ›")).size(13.0).color(if settings.lens.is_some() { style::TEXT } else { style::TEXT_DIM })).fill(if settings.lens.is_some() { style::FRIEND_DARK } else { Color32::TRANSPARENT }).min_size(Vec2::new(0.0, 28.0)));
                    self.picker_anchor[Picker::Lens as usize] = r.rect;
                    if r.on_hover_text("Tactical Lens: a role's bundle of overlays and tools").clicked() {
                        self.toggle_picker(Picker::Lens);
                    }
                    if let Some(l) = settings.lens {
                        if ui.add(egui::Button::new(RichText::new("Reset").size(12.0).color(style::TEXT_DIM)).min_size(Vec2::new(0.0, 28.0))).on_hover_text("Reset Lens: put its default overlays back").clicked() {
                            self.apply_lens(l, settings);
                        }
                    }
                    if !narrow {
                        self.flag_strip(ui);
                    }
                    ui.label(RichText::new(crate::live::fmt_clock(self.now())).monospace().size(13.0).color(style::TEXT_DIM)).on_hover_text("Match clock");
                    ui.separator();
                    let key = keymap.text(Action::Command);
                    let txt = if narrow { "Find".to_string() } else { format!("Find   {key}") };
                    if ui.add(egui::Button::new(RichText::new(txt).size(13.0).color(style::TEXT_DIM)).min_size(Vec2::new(0.0, 28.0))).on_hover_text(format!("Go to a flag, a mark or a grid square, place a quick callout, or run any command ({key})")).clicked() {
                        self.toggle_find();
                    }
                    if self.session.excluded {
                        // a quiet reminder that this match won't be learned from (#427)
                        let badge = egui::Button::new(RichText::new("Test").size(11.5).color(style::ACTIVE)).fill(Color32::from_rgba_unmultiplied(250, 214, 80, 28)).min_size(Vec2::new(0.0, 22.0));
                        if ui.add(badge).on_hover_text("Test match: it won't be learned from. Press to open Settings, where it can count again.").clicked() {
                            self.tab = Some(Tab::Settings);
                        }
                    }
                    let zen_txt = RichText::new("Zen").size(12.0).color(if self.exp.zen_mode { style::TEXT } else { style::TEXT_DIM });
                    let zen_btn = egui::Button::new(zen_txt).fill(if self.exp.zen_mode { style::ACCENT } else { Color32::TRANSPARENT }).min_size(Vec2::new(0.0, 28.0));
                    if ui.add(zen_btn).on_hover_text("Toggle Zen mode (hide floating panels and mark bar)").clicked() {
                        self.exp.zen_mode = !self.exp.zen_mode;
                    }
                });
            });
        });
        ev
    }

    /// One dot per open capture zone in capture order, coloured by owner (#447). A click opens the Flags
    /// drawer and moves the map to that zone.
    fn flag_strip(&mut self, ui: &mut egui::Ui) {
        let flags = self.flags_at(self.view_t);
        let mut zones = self.zones(&flags);
        zones.retain(|z| z.open);
        zones.sort_by_key(|z| z.number.unwrap_or(usize::MAX));
        if zones.is_empty() {
            return;
        }
        let mut go: Option<(f32, f32)> = None;
        ui.spacing_mut().item_spacing.x = 3.0;
        for z in zones.iter().take(12) {
            let p = &self.data.layer.slots[z.slot].points[z.point];
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::click());
            let col = style::flag_color(z.implied.unwrap_or(z.state));
            ui.painter().circle_filled(r.center(), if resp.hovered() { 6.0 } else { 5.0 }, col);
            if resp.on_hover_text(format!("{}: {}", p.name, z.state.label())).clicked() {
                go = Some((p.x, p.y));
            }
        }
        if let Some((x, y)) = go {
            self.tab = Some(Tab::Flags);
            self.go_to(x, y);
        }
    }

    fn tab_panel(&mut self, ctx: &egui::Context, settings: &mut Settings, settings_ui: &mut dyn FnMut(&mut egui::Ui)) {
        let Some(tab) = self.tab else { return };
        let rect = self.map_rect;
        let top = self.chrome_top(rect);
        // stop above the mark bar where the two would meet, and above the 3D view's list of controls
        let bar_left = rect.center().x - self.bar_cell(rect) * 4.0 - 14.0;
        let mut foot = GAP;
        if rect.left() + GAP + PANEL_W > bar_left {
            foot = GAP + BAR_H + 8.0;
        }
        if self.show_3d {
            foot = foot.max(HELP_H + 8.0);
        }
        let max_h = (rect.bottom() - foot - top - 20.0).max(120.0);
        // docked right, the drawer sits left of the details card so the two never overlap
        let (pos, pivot) = if self.drawer_right { (Pos2::new(rect.right() - GAP - 30.0 - GAP - DETAILS_W - 8.0, top), Align2::RIGHT_TOP) } else { (Pos2::new(rect.left() + GAP, top), Align2::LEFT_TOP) };
        let (mut flip, mut fold, mut close) = (false, false, false);
        let collapsed = self.drawer_collapsed;
        egui::Area::new(egui::Id::unique(("tab-panel", tab.label()))).order(egui::Order::Middle).pivot(pivot).fixed_pos(pos).show(ctx, |ui| {
            card().inner_margin(10.0).show(ui, |ui| {
                ui.set_width(PANEL_W - 20.0);
                // an area offers its content last frame's size, which would never let the panel grow
                ui.set_max_height(max_h);
                drawer_header(ui, tab.label(), self.drawer_right, collapsed, &mut flip, &mut fold, &mut close);
                if collapsed {
                    return;
                }
                egui::ScrollArea::vertical().id_salt(tab.label()).max_height(max_h).auto_shrink([false, true]).show(ui, |ui| match tab {
                    Tab::Contacts => {
                        self.marks_section(ui);
                        ui.separator();
                        ui.label(RichText::new("Our units").strong());
                        self.units_section(ui);
                    }
                    Tab::Flags => self.flags_section(ui),
                    Tab::Losses => {
                        self.vehicles_section(ui, settings);
                        ui.separator();
                        ui.label(RichText::new("Vehicle losses").strong());
                        self.losses_section(ui);
                        ui.separator();
                        ui.label(RichText::new("Outcomes").strong());
                        self.outcomes_section(ui);
                    }
                    Tab::Plan => self.plan_section(ui),
                    Tab::Intel => {
                        if self.intel.ui(ui, settings, &mut self.cfg) {
                            self.push_input(None);
                        }
                        ui.separator();
                        ui.label(RichText::new("FOB spots").strong());
                        self.fobs_section(ui);
                        ui.separator();
                        ui.label(RichText::new("Supply roads").strong());
                        self.supply_section(ui, settings);
                        ui.separator();
                        ui.label(RichText::new("Ambush and mine spots").strong());
                        self.ambush_section(ui, settings);
                        ui.separator();
                        ui.label(RichText::new("FOB supply").strong());
                        self.fob_supply_section(ui, settings);
                        self.exp_intel_sections(ui, settings);
                    }
                    Tab::View => self.view_section(ui, settings),
                    Tab::Settings => {
                        self.test_match_toggle(ui);
                        ui.separator();
                        settings_ui(ui);
                    }
                });
            });
        });
        if flip {
            settings.drawer_right = !settings.drawer_right;
            self.drawer_right = settings.drawer_right;
        }
        if fold {
            settings.drawer_collapsed = !settings.drawer_collapsed;
            self.drawer_collapsed = settings.drawer_collapsed;
        }
        if close {
            self.tab = None;
        }
    }

    /// The switch that marks this match as a test (#427): kept, but never learned from.
    pub(super) fn test_match_toggle(&mut self, ui: &mut egui::Ui) {
        let mut on = self.session.excluded;
        let tip = "Keep this match, but leave it out of the FOB model, the rule weights and the homeserver's history";
        if crate::widgets::toggle_row(ui, &mut on, "Test match (exclude from learning)", true, tip, "").changed() {
            self.set_test_match(on);
        }
    }

    /// Mark this match as a test or count it again, and save it (#427).
    pub(super) fn set_test_match(&mut self, on: bool) {
        if self.session.excluded != on {
            self.session.excluded = on;
            self.after_change(None);
        }
    }

    /// The bottom edge for keys drawn in the map's bottom-left corner: clear of the mark bar and the
    /// 3D view's list of controls.
    pub(super) fn corner_floor(&self, rect: Rect) -> f32 {
        let mut foot = if self.exp.zen_mode { GAP } else { GAP + BAR_H + 8.0 };
        if self.show_3d {
            foot = foot.max(HELP_H + 8.0);
        }
        rect.bottom() - foot
    }

    /// Width of one tool on the mark bar: words when they fit between the bottom corners, else icons.
    fn bar_cell(&self, rect: Rect) -> f32 {
        let corners = if self.show_3d { 480.0 } else { 320.0 };
        if rect.width() - corners >= 84.0 * 11.0 { 84.0 } else { 44.0 }
    }

    fn mark_bar(&mut self, ctx: &egui::Context, keymap: &Keymap) {
        const TOOLS: [(Action, MarkKind); 9] = [
            (Action::Seen, MarkKind::Seen),
            (Action::Sound, MarkKind::Sound),
            (Action::Bearing, MarkKind::Bearing),
            (Action::Death, MarkKind::Death),
            (Action::RallyHab, MarkKind::Rally),
            (Action::Fob, MarkKind::Fob),
            (Action::Vehicle, MarkKind::Vehicle),
            (Action::Cleared, MarkKind::Cleared),
            (Action::Friendly, MarkKind::Friendly),
        ];
        let rect = self.map_rect;
        let cell = self.bar_cell(rect);
        let words = cell > 50.0;
        let pos = Pos2::new(rect.center().x, rect.bottom() - GAP);
        egui::Area::new(egui::Id::unique("mark-bar")).order(egui::Order::Middle).pivot(Align2::CENTER_BOTTOM).fixed_pos(pos).show(ctx, |ui| {
            card().inner_margin(4.0).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
                ui.horizontal(|ui| {
                    for (a, k) in TOOLS {
                        let hab = k == MarkKind::Rally && self.tool == Tool::Place(MarkKind::Hab);
                        let armed = hab || self.tool == Tool::Place(k) || (k == MarkKind::Fob && self.tool == Tool::Place(MarkKind::Weapon));
                        let name = match k {
                            MarkKind::Rally if armed && !hab => "Rally",
                            MarkKind::Rally if hab => "HAB",
                            MarkKind::Rally => "Rally / HAB",
                            MarkKind::Death => "Death",
                            MarkKind::Friendly if armed => self.friendly_kind.label(),
                            _ => k.label(),
                        };
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(cell - 2.0, BAR_H - 8.0), Sense::click());
                        let p = ui.painter();
                        p.rect_filled(r, 3.0, if armed { style::ACCENT } else if resp.hovered() { Color32::from_rgb(52, 52, 54) } else { Color32::TRANSPARENT });
                        // on the red of an armed tool a red icon would vanish
                        let icon = Pos2::new(r.center().x - 10.0, r.top() + if words { 11.0 } else { r.height() * 0.5 });
                        if armed {
                            p.circle_filled(icon, 10.0, Color32::from_black_alpha(150));
                        }
                        style::draw_mark(p, icon, if hab { MarkKind::Hab } else { k }, Some(self.friendly_kind), 6.5, 1.0, false);
                        p.text(icon + Vec2::new(20.0, 0.0), Align2::CENTER_CENTER, keymap.text(a), egui::FontId::monospace(12.0), style::TEXT);
                        if words {
                            p.text(r.center_bottom() - Vec2::new(0.0, 1.0), Align2::CENTER_BOTTOM, name, egui::FontId::proportional(11.0), if armed { style::TEXT } else { style::TEXT_DIM });
                        }
                        match k {
                            MarkKind::Rally => self.picker_anchor[Picker::RallyHab as usize] = r,
                            MarkKind::Friendly => self.picker_anchor[Picker::Friendly as usize] = r,
                            MarkKind::Fob => self.picker_anchor[Picker::Fob as usize] = r,
                            _ => {}
                        }
                        let how = match k {
                            MarkKind::Cleared => "Click the corners of the area, then double-click or press Enter. Or drag out a circle.",
                            MarkKind::Rally | MarkKind::Fob => "Click the map to place it.",
                            MarkKind::Bearing => "For a call such as \"contact, 245 from me\". Drag from the caller towards the enemy, or click the caller and type the degrees.",
                            _ => "Click the map to place it. Drag while placing to set its heading.",
                        };
                        let resp = resp.on_hover_text(format!("{} ({})\n{how}", if k == MarkKind::Rally { "Rally or HAB" } else { k.label() }, keymap.text(a)));
                        if resp.clicked() {
                            match k {
                                // several options behind this button: list them (#107)
                                MarkKind::Rally => self.toggle_picker(Picker::RallyHab),
                                MarkKind::Friendly => self.toggle_picker(Picker::Friendly),
                                MarkKind::Fob => self.toggle_picker(Picker::Fob),
                                _ if armed => {
                                    self.cancel_bearing();
                                    self.tool = Tool::Select;
                                }
                                _ => self.arm(k),
                            }
                        }
                    }
                });
            });
        });
    }

    /// What the next click does, just above the mark bar, with the ground under the cursor when the
    /// cursor tooltip is off.
    pub(super) fn draw_hint(&self, painter: &egui::Painter, rect: Rect, readout: Option<String>) {
        let mut hint = match self.tool {
            Tool::Select if self.show_3d && self.mortar_open => "Click: mortar target  ·  Ctrl+click: firing point  ·  Alt+click: place menu".to_string(),
            Tool::Select if self.lens.open && self.lens.pinned => "Explain pinned  ·  Click: move pin  ·  Esc: unpin  ·  Right-click / Alt+click: map menu".to_string(),
            Tool::Select if self.lens.open => "Click: pin Explain here  ·  Right-click / Alt+click: map menu".to_string(),
            Tool::Select => String::new(),
            Tool::Place(MarkKind::Friendly) if self.friendly_kind == FriendlyKind::Deployable => format!("Click to place: our {}", self.deploy_kind.label()),
            Tool::Place(MarkKind::Friendly) => format!("Click to place: Friendly {}", self.friendly_kind.label()),
            Tool::Place(MarkKind::Weapon) => format!("Click to place: enemy {}", self.deploy_kind.label()),
            Tool::Place(MarkKind::Bearing) if self.show_3d => "Click where the caller stands, then type the degrees or click towards the enemy".into(),
            Tool::Place(MarkKind::Bearing) => "Drag from the caller towards the enemy, or click the caller and type the degrees".into(),
            Tool::Place(k) => format!("Click to place: {}", k.label()),
            Tool::Exposure => self.exposure_hud(),
            Tool::Route => self.route_hud(),
        };
        if !self.follow && self.view_t <= self.now() {
            if !hint.is_empty() {
                hint += "  ·  ";
            }
            hint += &format!("new marks at {}", fmt_clock(self.view_t));
        }
        let mut p = Pos2::new(rect.center().x, rect.bottom() - GAP - BAR_H - 8.0);
        if !hint.is_empty() {
            style::label(painter, p, Align2::CENTER_BOTTOM, &hint, 13.0, style::TEXT);
            p.y -= 18.0;
        }
        if let Some(r) = readout {
            style::label(painter, p, Align2::CENTER_BOTTOM, &r, 13.0, style::ACTIVE);
        }
    }

    /// Top left of the heat legend: the corner, or under the top bar when that reaches across.
    pub(super) fn legend_at(&self, rect: Rect, w: f32) -> Pos2 {
        if rect.width() < NARROW {
            // clear of the tool column too, which a small window pushes up
            Pos2::new(rect.right() - w - GAP - 42.0, self.chrome_top(rect))
        } else {
            Pos2::new(rect.right() - w - GAP, rect.top() + GAP + 2.0)
        }
    }

    /// Standalone Route tool controls, beside the tool column whenever Route is armed.
    fn route_card(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        let rect = self.map_rect;
        let top = self.legend_at(rect, 0.0).y + 54.0;
        egui::Area::new(egui::Id::unique("route-card")).order(egui::Order::Middle).pivot(Align2::RIGHT_TOP).fixed_pos(Pos2::new(rect.right() - GAP - 30.0 - GAP, top)).show(ctx, |ui| {
            card().inner_margin(10.0).show(ui, |ui| {
                ui.set_width(DETAILS_W - 20.0);
                self.route_controls(ui, settings);
                if self.session.state.route.pts.len() >= 2 {
                    let pts = self.session.state.route.pts.clone();
                    self.exp_profile_widget(ui, &pts, self.session.revision);
                }
            });
        });
    }

    /// The selected mark, editable, beside the tool column.
    fn details_card(&mut self, ctx: &egui::Context) {
        let Some(id) = self.selected else { return };
        if self.session.mark(id).is_none() {
            self.selected = None;
            return;
        }
        let rect = self.map_rect;
        let top = self.legend_at(rect, 0.0).y + 54.0;
        egui::Area::new(egui::Id::unique("details")).order(egui::Order::Middle).pivot(Align2::RIGHT_TOP).fixed_pos(Pos2::new(rect.right() - GAP - 30.0 - GAP, top)).show(ctx, |ui| {
            card().inner_margin(10.0).show(ui, |ui| {
                ui.set_width(DETAILS_W - 20.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Selected mark").size(11.0).color(style::TEXT_DIM));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Close").clicked() {
                            self.selected = None;
                        }
                    });
                });
                self.mark_editor(ui, id);
                self.fob_supply_card(ui, id);
            });
        });
    }

    // ---------------------------------------------------------------- find

    pub(super) fn toggle_find(&mut self) {
        self.find = if self.find.is_some() { None } else { Some(Find::default()) };
    }

    /// Bring a spot to the middle of whichever view is open.
    pub(super) fn go_to(&mut self, x: f32, y: f32) {
        self.view.center = (x, y);
        let (mw, mh) = (self.data.meta.width, self.data.meta.height);
        let fit = (self.map_rect.width() / mw).min(self.map_rect.height() / mh);
        self.view.zoom = self.view.zoom.max(fit * 2.0);
        if self.show_3d {
            if let Some(v) = &mut self.view3d {
                v.look_at(x, y, 350.0);
            }
        }
    }

    fn entries(&self, settings: &Settings, keymap: &Keymap) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        let mut add = |label: String, hint: String, act: Do| out.push(Entry { label, hint, act });
        let flags = self.flags_at(self.view_t);
        for z in self.zones(&flags).iter().filter(|z| z.open) {
            let s = &self.data.layer.slots[z.slot];
            if let Some(p) = s.points.get(z.point) {
                add(format!("Go to flag {}", p.name), style::grid_ref_sub(p.x, p.y), Do::Goto(p.x, p.y));
            }
        }
        for s in &self.data.layer.slots {
            if let Some(t) = s.team {
                add(format!("Go to {} main", if t == self.session.my_team { "our" } else { "enemy" }), style::grid_ref_sub(s.x, s.y), Do::Goto(s.x, s.y));
            }
        }
        for t in Tab::ALL {
            add(format!("Open {}", t.label()), String::new(), Do::Tab(t));
        }
        for (k, a) in [
            (MarkKind::Seen, Action::Seen),
            (MarkKind::Sound, Action::Sound),
            (MarkKind::Bearing, Action::Bearing),
            (MarkKind::Death, Action::Death),
            (MarkKind::Rally, Action::RallyHab),
            (MarkKind::Hab, Action::RallyHab),
            (MarkKind::Fob, Action::Fob),
            (MarkKind::Vehicle, Action::Vehicle),
            (MarkKind::Cleared, Action::Cleared),
        ] {
            add(format!("Place {}", k.label()), keymap.text(a), Do::Place(k, None));
        }
        for k in FriendlyKind::ALL {
            add(format!("Place friendly {}", k.label()), keymap.text(Action::Friendly), Do::Place(MarkKind::Friendly, Some(k)));
        }
        for (i, n) in MAP_STYLES.iter().enumerate() {
            if i != map_style(settings) {
                add(format!("Map style: {n}"), String::new(), Do::Style(i));
            }
        }
        match settings.heat_mode {
            HeatMode::Relative => add("Heat: expected headcount".into(), keymap.text(Action::HeatMode), Do::Heat(HeatMode::Headcount)),
            HeatMode::Headcount => add("Heat: likelihood".into(), keymap.text(Action::HeatMode), Do::Heat(HeatMode::Relative)),
        }
        for p in HeatPalette::ALL {
            if settings.heat_palette != p {
                add(format!("Heat palette: {}", p.label()), String::new(), Do::Palette(p));
            }
        }
        for l in Lens::ALL {
            if settings.lens != Some(l) {
                add(format!("Lens: {}", l.label()), l.blurb().into(), Do::Lens(l));
            }
        }
        if let Some(l) = settings.lens {
            add(format!("Reset Lens ({})", l.label()), "Restore its default overlays".into(), Do::ResetLens);
            add("Clear Lens".into(), String::new(), Do::ClearLens);
        }
        add(if settings.show_recon_gaps { "Hide recon gaps & optimal search" } else { "Show recon gaps & optimal search" }.into(), String::new(), Do::ToggleExp("recon"));
        add(if settings.show_threat_rings { "Hide hostile threat rings (WEZ)" } else { "Show hostile threat rings (WEZ)" }.into(), String::new(), Do::ToggleExp("threats"));
        add(if settings.show_hab_proxy { "Hide HAB overrun rings" } else { "Show HAB overrun rings" }.into(), String::new(), Do::ToggleExp("hab_proxy"));
        add(if settings.show_fob_advisor { "Hide friendly FOB advisor" } else { "Show friendly FOB advisor" }.into(), String::new(), Do::ToggleExp("fob_advisor"));
        add(if settings.show_rally_advisor { "Hide rally burn risk and pockets" } else { "Show rally burn risk and pockets" }.into(), String::new(), Do::ToggleExp("rally_advisor"));
        add(if settings.show_fob_supply { "Hide FOB supply state" } else { "Show FOB supply state (starvation estimate)" }.into(), String::new(), Do::ToggleExp("fob_supply"));
        add(if settings.show_heli_lz { "Hide helicopter landing zones" } else { "Show helicopter landing zones (AA cover)" }.into(), String::new(), Do::ToggleExp("heli_lz"));
        add(if settings.show_commander_strikes { "Hide Commander strike zones" } else { "Show Commander strike zones" }.into(), String::new(), Do::ToggleExp("strikes"));
        add(if settings.pin_commander_hud { "Unpin Commander asset timers" } else { "Pin Commander asset timers" }.into(), String::new(), Do::ToggleExp("cmd_hud"));
        add(if settings.show_ticket_forecast { "Hide endgame ticket forecast strip" } else { "Show endgame ticket forecast strip" }.into(), String::new(), Do::ToggleExp("ticket_forecast"));
        add(if settings.show_raas_probs { "Hide RAAS next-flag probabilities" } else { "Show RAAS next-flag probabilities" }.into(), String::new(), Do::ToggleExp("raas_probs"));
        add(if settings.show_raas_probes { "Hide best scout points" } else { "Show best scout points" }.into(), String::new(), Do::ToggleExp("raas_probes"));
        add(if settings.show_telemetry_strip { "Hide C2 telemetry strip" } else { "Show C2 telemetry strip" }.into(), String::new(), Do::ToggleExp("telemetry"));
        add(if settings.show_playbook { "Hide the scrim playbook" } else { "Show the scrim playbook (past openings)" }.into(), String::new(), Do::ToggleExp("playbook"));
        add(if settings.show_rollout { "Hide the opening rollout" } else { "Show the opening rollout (meet-line)" }.into(), String::new(), Do::ToggleExp("rollout"));
        for (i, m) in squadprob_core::rollout::RolloutMode::ALL.iter().enumerate() {
            if !settings.show_rollout || settings.rollout_mode as usize != i {
                add(format!("Rollout: {}", m.label().to_lowercase()), String::new(), Do::RolloutMode(i as u8));
            }
        }
        add(if settings.show_model_lens { "Hide the Model Lens" } else { "Show the Model Lens (why the model says so)" }.into(), String::new(), Do::ToggleExp("lens"));
        if self.hover_world.is_some() {
            add("Explain the model at the cursor (Inspect)".into(), String::new(), Do::Inspect);
        }
        if self.lens.open {
            add("Close the Explain inspector".into(), String::new(), Do::ToggleExp("explain"));
        }
        add(if settings.show_defilade { "Hide hull-down defilade" } else { "Show hull-down defilade" }.into(), String::new(), Do::ToggleExp("defilade"));
        add(if settings.mortar_show_ranges { "Hide mortar range circles" } else { "Show mortar range circles" }.into(), String::new(), Do::ToggleExp("mortar_ranges"));
        add(if settings.mortar_show_cone { "Hide mortar flightpath cone" } else { "Show mortar flightpath cone" }.into(), String::new(), Do::ToggleExp("mortar_cone"));
        add(if settings.show_counter_battery { "Hide counter-battery origins" } else { "Show counter-battery origins" }.into(), String::new(), Do::ToggleExp("counter_battery"));
        add(if self.session.excluded { "Count this match again" } else { "Mark as test match (exclude from learning)" }.into(), String::new(), Do::TestMatch);
        add(if self.exp.zen_mode { "Exit Zen mode" } else { "Enter Zen mode (hide panels)" }.into(), String::new(), Do::Zen);
        if self.no_supply_reason().is_none() {
            add(if settings.show_ambush_spots { "Hide ambush and mine spots" } else { "Show ambush and mine spots" }.into(), String::new(), Do::ToggleExp("ambush"));
        }
        if self.no_supply_reason().is_none() {
            for (label, v) in [("Hide the supply roads", SupplyView::Off), ("Supply roads: enemy trucks", SupplyView::Enemy), ("Supply roads: our trucks", SupplyView::Ours)] {
                if settings.supply_roads != v {
                    add(label.into(), String::new(), Do::Supply(v));
                }
            }
        }
        if self.gpu.is_some() {
            let on = self.show_3d && !self.leaving_3d;
            add(if on { "Switch to 2D" } else { "Switch to 3D" }.into(), keymap.text(Action::View3d), Do::Act(Action::View3d));
            let top = self.view3d.as_ref().is_some_and(|v| v.is_top_down());
            add(if !on { "Tilt into 3D (angled)" } else if top { "Tilt to the angled 3D view" } else { "Snap to top-down" }.into(), keymap.text(Action::Tilt), Do::Act(Action::Tilt));
            if on {
                add(if settings.show3d_fx { "Hide sharper 3D lighting" } else { "Show sharper 3D lighting" }.into(), String::new(), Do::ToggleExp("3d_fx"));
            }
        }
        add(if settings.show_contour_labels { "Hide contour labels" } else { "Show contour labels" }.into(), String::new(), Do::ToggleExp("contour_labels"));
        add(if settings.show_spot_heights { "Hide summit heights" } else { "Show summit heights" }.into(), String::new(), Do::ToggleExp("spot_heights"));
        add(if settings.show_grid { "Hide the grid" } else { "Show the grid" }.into(), keymap.text(Action::Grid), Do::Act(Action::Grid));
        add("Exposure tool".into(), keymap.text(Action::Exposure), Do::Act(Action::Exposure));
        add("Route tool".into(), keymap.text(Action::Route), Do::Act(Action::Route));
        add(if self.route_avoid_threats(settings) { "Route: ignore threats" } else { "Route: avoid threats (WEZ & infantry)" }.into(), String::new(), Do::ToggleExp("route_threats"));
        add("Mortar calculator".into(), String::new(), Do::Mortar);
        add(if settings.pin_vehicles { "Unpin the enemy vehicle board" } else { "Pin the enemy vehicle board to the map" }.into(), String::new(), Do::PinVehicles);
        add("Fit the map to the window".into(), String::new(), Do::Fit);
        add("Jump to now".into(), keymap.text(Action::Now), Do::Act(Action::Now));
        add("Undo".into(), keymap.text(Action::Undo), Do::Act(Action::Undo));
        add("Redo".into(), keymap.text(Action::Redo), Do::Act(Action::Redo));
        add("Export this match".into(), String::new(), Do::Export);
        add("New match".into(), String::new(), Do::Back);
        // marks last: there can be many, and an empty query should list the commands first
        let mut marks: Vec<&Mark> = self.session.state.marks.iter().collect();
        marks.sort_by(|a, b| b.t.total_cmp(&a.t));
        for m in marks {
            let kind = match m.kind {
                MarkKind::Friendly => m.friendly.unwrap_or_default().label(),
                k => k.label(),
            };
            let label = if m.label.is_empty() { String::new() } else { format!(" {}", m.label) };
            add(format!("Mark {kind}{label}"), format!("{}  {}", style::grid_ref_sub(m.x, m.y), fmt_clock(m.t)), Do::Mark(m.id));
        }
        out
    }

    fn find_box(&mut self, ctx: &egui::Context, settings: &mut Settings, keymap: &Keymap) -> LiveEvent {
        let Some(mut find) = self.find.take() else { return LiveEvent::None };
        let q = find.query.trim().to_string();
        let mut hits: Vec<(usize, Entry)> = self.entries(settings, keymap).into_iter().filter_map(|e| score(&q, &e.label).map(|s| (s, e))).collect();
        hits.sort_by_key(|h| h.0);
        if let Some((x, y)) = parse_grid(&q).filter(|p| p.0 < self.data.meta.width && p.1 < self.data.meta.height) {
            hits.insert(0, (0, Entry { label: format!("Go to grid {}", q.to_uppercase()), hint: String::new(), act: Do::Goto(x, y) }));
        } else if let Ok(c) = squadprob_core::sitrep::parse_callout_with_marks(&q, self.data.meta.width, self.data.meta.height, &self.session.state.marks, self.view_t) {
            hits.insert(0, (0, Entry { label: format!("Place: {}", c.summary), hint: c.grid_label.clone(), act: Do::Callout(c) }));
        }
        let (up, down, enter, esc) = ctx.input_mut(|i| {
            let mut k = |k| i.consume_key(egui::Modifiers::NONE, k);
            (k(Key::ArrowUp), k(Key::ArrowDown), k(Key::Enter), k(Key::Escape))
        });
        if down {
            find.sel += 1;
        }
        if up {
            find.sel = find.sel.saturating_sub(1);
        }
        find.sel = find.sel.min(hits.len().saturating_sub(1));
        let mut pick = (enter && !hits.is_empty()).then_some(find.sel);
        let rect = self.map_rect;
        let (mw, mh) = (self.data.meta.width, self.data.meta.height);
        let hint = squadprob_core::sitrep::callout_hint_with_marks(&find.query, mw, mh, &self.session.state.marks, self.view_t);
        let list_h = find_list_height(hits.len(), (rect.height() - 260.0).clamp(120.0, 330.0));
        let area = egui::Area::new(egui::Id::unique("find")).order(egui::Order::Foreground).pivot(Align2::CENTER_TOP).fixed_pos(Pos2::new(rect.center().x, self.chrome_top(rect) + 20.0)).show(ctx, |ui| {
            card().inner_margin(8.0).show(ui, |ui| {
                ui.set_width(440.0);
                let before = find.query.clone();
                let r = crate::widgets::field(ui, &mut find.query, false, |t| t.hint_text("Find a flag, a mark, a grid square like C4-5, or a command").desired_width(f32::INFINITY));
                if !find.shown {
                    r.request_focus();
                }
                if find.query != before {
                    find.sel = 0;
                }
                callout_guide(ui, hint.as_ref());
                ui.add_space(4.0);
                if hits.is_empty() {
                    ui.label(RichText::new("Nothing matches.").color(style::TEXT_DIM));
                }
                // a fixed height from the number of rows, so the box never keeps an old, smaller size (#425)
                egui::ScrollArea::vertical().id_salt("find-list").auto_shrink([false, false]).min_scrolled_height(list_h).max_height(list_h).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    for (i, (_, e)) in hits.iter().enumerate() {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::click());
                        let on = i == find.sel;
                        if on && (up || down) {
                            resp.scroll_to_me(None);
                        }
                        let p = ui.painter();
                        p.rect_filled(r, 3.0, if on { style::ACCENT } else if resp.hovered() { Color32::from_rgb(52, 52, 54) } else { Color32::TRANSPARENT });
                        p.text(r.left_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, &e.label, egui::FontId::proportional(13.0), style::TEXT);
                        p.text(r.right_center() - Vec2::new(8.0, 0.0), Align2::RIGHT_CENTER, &e.hint, egui::FontId::monospace(11.5), style::TEXT_DIM);
                        if resp.clicked() {
                            pick = Some(i);
                        }
                    }
                });
            });
        });
        let outside = find.shown && ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !area.response.rect.contains(q)));
        find.shown = true;
        find.rect = Some(area.response.rect);
        if let Some((_, e)) = pick.and_then(|i| hits.into_iter().nth(i)) {
            return self.run_find(e.act, settings);
        }
        if !esc && !outside {
            self.find = Some(find);
        }
        LiveEvent::None
    }

    fn run_find(&mut self, act: Do, settings: &mut Settings) -> LiveEvent {
        match act {
            Do::Goto(x, y) => self.go_to(x, y),
            Do::Mark(id) => {
                if let Some((x, y)) = self.session.mark(id).map(|m| (m.x, m.y)) {
                    self.selected = Some(id);
                    self.go_to(x, y);
                }
            }
            Do::Place(k, f) => {
                if let Some(f) = f {
                    self.friendly_kind = f;
                }
                self.tool = Tool::Place(k);
                self.poly.clear();
                self.cancel_bearing();
            }
            Do::Style(i) => settings.map_look = i as u8,
            Do::Heat(m) => settings.heat_mode = m,
            Do::Palette(p) => settings.heat_palette = p,
            Do::Supply(v) => settings.supply_roads = v,
            Do::ToggleExp(k) => match k {
                "recon" => settings.show_recon_gaps = !settings.show_recon_gaps,
                "threats" => settings.show_threat_rings = !settings.show_threat_rings,
                "hab_proxy" => settings.show_hab_proxy = !settings.show_hab_proxy,
                "ambush" => settings.show_ambush_spots = !settings.show_ambush_spots,
                "fob_advisor" => settings.show_fob_advisor = !settings.show_fob_advisor,
                "rally_advisor" => settings.show_rally_advisor = !settings.show_rally_advisor,
                "fob_supply" => settings.show_fob_supply = !settings.show_fob_supply,
                "heli_lz" => settings.show_heli_lz = !settings.show_heli_lz,
                "strikes" => settings.show_commander_strikes = !settings.show_commander_strikes,
                "cmd_hud" => settings.pin_commander_hud = !settings.pin_commander_hud,
                "ticket_forecast" => settings.show_ticket_forecast = !settings.show_ticket_forecast,
                "raas_probs" => settings.show_raas_probs = !settings.show_raas_probs,
                "raas_probes" => settings.show_raas_probes = !settings.show_raas_probes,
                "telemetry" => settings.show_telemetry_strip = !settings.show_telemetry_strip,
                "rollout" => settings.show_rollout = !settings.show_rollout,
                "playbook" => settings.show_playbook = !settings.show_playbook,
                "lens" => settings.show_model_lens = !settings.show_model_lens,
                "explain" => {
                    if self.lens.open {
                        self.close_lens();
                    } else {
                        self.lens.open = true;
                    }
                }
                "defilade" => {
                    settings.show_defilade = !settings.show_defilade;
                    if settings.show_defilade {
                        self.tab = Some(Tab::Intel);
                    }
                }
                "mortar_ranges" => settings.mortar_show_ranges = !settings.mortar_show_ranges,
                "mortar_cone" => settings.mortar_show_cone = !settings.mortar_show_cone,
                "counter_battery" => settings.show_counter_battery = !settings.show_counter_battery,
                "3d_fx" => settings.show3d_fx = !settings.show3d_fx,
                "spot_heights" => settings.show_spot_heights = !settings.show_spot_heights,
                "contour_labels" => settings.show_contour_labels = !settings.show_contour_labels,
                "route_threats" => {
                    let on = !self.route_avoid_threats(settings);
                    self.set_route_avoid_threats(on, settings);
                }
                _ => {}
            },
            Do::RolloutMode(i) => {
                settings.rollout_mode = i;
                settings.show_rollout = true;
            }
            Do::Inspect => {
                if let Some((x, y)) = self.hover_world {
                    self.inspect_at(x, y, None);
                }
            }
            Do::TestMatch => self.set_test_match(!self.session.excluded),
            Do::Callout(c) => self.apply_callout(c),
            Do::Zen => self.exp.zen_mode = !self.exp.zen_mode,
            Do::Lens(l) => self.apply_lens(l, settings),
            Do::ResetLens => {
                if let Some(l) = settings.lens {
                    self.apply_lens(l, settings);
                }
            }
            Do::ClearLens => settings.lens = None,
            Do::Act(a) => return self.handle_actions(&[a], settings),
            Do::Tab(t) => self.tab = Some(t),
            Do::PinVehicles => settings.pin_vehicles = !settings.pin_vehicles,
            Do::Mortar => self.mortar_open = true,
            Do::Fit => self.view.fitted = false,
            Do::Export => return LiveEvent::Export,
            Do::Back => return LiveEvent::BackToPicker,
        }
        LiveEvent::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_grid_squares_read_back() {
        for g in ["A1-7", "C2-4", "C2-6", "J13-5", "AA3-1"] {
            let (x, y) = parse_grid(g).unwrap();
            assert_eq!(style::grid_ref(x, y), g);
        }
        for g in ["A1-7-7", "G9-7-1", "C2-4-5", "AA3-1-9", "J13-3-3"] {
            let (x, y) = parse_grid(g).unwrap();
            assert_eq!(style::grid_ref_sub(x, y), g);
        }
        let (x, y) = parse_grid("g9-7-1").unwrap();
        assert!((x - (6.0 * 300.0 + 16.667)).abs() < 0.1 && (y - (8.0 * 300.0 + 83.333)).abs() < 0.1);
        assert_eq!(parse_grid(" c2 "), Some((750.0, 450.0)));
        for bad in ["", "C", "7", "C0", "C2-0", "C2-4-0", "C2-4-1-1", "C2--1", "C2-", "3D", "flag 2", "ABC1"] {
            assert_eq!(parse_grid(bad), None, "{bad}");
        }
    }

    /// Zen mode hides the drawer and the mark bar, so their margins collapse (#477).
    #[test]
    fn zen_mode_collapses_the_drawer_and_mark_bar_margins() {
        let (mut l, _ctx) = testlive::live();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0));
        l.tab = Some(Tab::Losses);
        l.drawer_right = false;
        l.drawer_collapsed = false;
        l.exp.zen_mode = false;
        assert_eq!(l.chrome_left(rect), GAP + PANEL_W + 8.0);
        l.show_3d = false;
        assert_eq!(l.corner_floor(rect), 900.0 - (GAP + BAR_H + 8.0));
        l.exp.zen_mode = true;
        assert_eq!(l.chrome_left(rect), 3.0);
        assert_eq!(l.corner_floor(rect), 900.0 - GAP);
        l.show_3d = true;
        assert_eq!(l.corner_floor(rect), 900.0 - (HELP_H + 8.0).max(GAP));
    }

    #[test]
    fn the_list_height_depends_only_on_the_number_of_rows() {
        assert_eq!(find_list_height(0, 330.0), 0.0);
        // one row still gets a few rows' worth, so the box doesn't jump about
        assert_eq!(find_list_height(1, 330.0), 3.0 * FIND_ROW);
        assert_eq!(find_list_height(5, 330.0), 5.0 * FIND_ROW);
        assert_eq!(find_list_height(500, 330.0), 330.0);
        assert_eq!(find_list_height(2, 50.0), 50.0);
    }

    /// One frame of the find box on a 1400 x 900 screen; where it was drawn.
    fn find_frame(l: &mut Live, ctx: &egui::Context, set: &mut Settings, keymap: &Keymap) -> Rect {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))), ..Default::default() };
        ctx.run_ui(input, |ui| {
            l.find_box(ui.ctx(), set, keymap);
        })
        .textures_delta
        .clear();
        l.find.as_ref().and_then(|f| f.rect).expect("the find box stays open")
    }

    /// Typing something that matches nothing and clearing it again gives the box its full size back
    /// (#425).
    #[test]
    fn the_find_box_grows_back_after_a_query_that_matched_nothing() {
        let (mut l, ctx) = testlive::live();
        l.map_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0));
        let (mut set, keymap) = (Settings::default(), Keymap::default());
        l.toggle_find();
        let mut settle = |l: &mut Live, set: &mut Settings| {
            let mut r = Rect::NOTHING;
            for _ in 0..4 {
                r = find_frame(l, &ctx, set, &keymap);
            }
            r
        };
        let full = settle(&mut l, &mut set);
        assert!(full.height() > 200.0, "{full:?}");
        l.find.as_mut().unwrap().query = "zzqqzz".into();
        let empty = settle(&mut l, &mut set);
        assert!(empty.height() < full.height() - 100.0, "{empty:?} vs {full:?}");
        l.find.as_mut().unwrap().query.clear();
        let back = settle(&mut l, &mut set);
        assert!((back.height() - full.height()).abs() < 0.5, "{back:?} vs {full:?}");
        assert!((back.width() - full.width()).abs() < 0.5);
    }

    /// The guide under the input reads the callout as it is typed (#431).
    #[test]
    fn the_callout_guide_follows_what_is_typed() {
        let hint = squadprob_core::sitrep::callout_hint("btr C4-5", 2000.0, 2000.0).unwrap();
        assert!(hint.ready, "{hint:?}");
        assert!(hint.next_tokens.starts_with("Enter to place"), "{hint:?}");
        assert!(squadprob_core::sitrep::callout_hint("", 2000.0, 2000.0).is_none());
        let off = squadprob_core::sitrep::callout_hint("btr Z9", 2000.0, 2000.0).unwrap();
        assert!(off.error.is_some() && !off.ready, "{off:?}");
        // drawing it, with and without a hint, doesn't panic
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |ui| {
            callout_guide(ui, Some(&hint));
            callout_guide(ui, Some(&off));
            callout_guide(ui, None);
        })
        .textures_delta
        .clear();
    }

    #[test]
    fn find_wants_every_word_and_prefers_word_starts() {
        assert_eq!(score("", "Undo"), Some(0));
        assert!(score("flag zzz", "Go to flag Mine").is_none());
        assert!(score("MINE flag", "Go to flag Mine").is_some());
        assert!(score("hab", "Place HAB").unwrap() < score("hab", "Go to flag Rehab").unwrap());
        assert!(score("place", "Place HAB").unwrap() < score("place", "Go to flag Market place").unwrap());
    }
}
