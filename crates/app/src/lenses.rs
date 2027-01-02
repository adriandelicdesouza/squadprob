//! Role-based Tactical Lenses (#446). A Lens applies a curated bundle of overlays and tools; the
//! View toggles still work on top as manual overrides, and Reset Lens puts the bundle back.

use super::*;
use crate::store::Lens;

/// What a Lens switches. Every field is set (on or off) so a Lens always lands on the same picture.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Bundle {
    pub rollout: bool,
    pub flags: bool,
    pub lanes: bool,
    pub next_chances: bool,
    pub mains: bool,
    pub recon: bool,
    pub threats: bool,
    pub hab_proxy: bool,
    pub fob_advisor: bool,
    pub rally_advisor: bool,
    pub heli_lz: bool,
    pub fob_supply: bool,
    pub strikes: bool,
    pub cmd_hud: bool,
    pub telemetry: bool,
    pub emplacement_reach: bool,
    pub defilade: bool,
    pub model_lens: bool,
    pub mortar_ranges: bool,
    pub mortar_cone: bool,
    pub counter_battery: bool,
    pub hunts: bool,
    pub mortar_open: bool,
    pub explain: bool,
    pub pin_vehicles: bool,
    pub raas_probes: bool,
    pub ticket_forecast: bool,
    pub route_avoid_threats: bool,
}

pub(super) fn bundle(l: Lens) -> Bundle {
    let none = Bundle::default();
    match l {
        Lens::SquadLeader => Bundle { rollout: true, rally_advisor: true, flags: true, lanes: true, next_chances: true, mains: true, telemetry: true, raas_probes: true, ticket_forecast: true, route_avoid_threats: true, ..none },
        Lens::Commander => Bundle { flags: true, lanes: true, next_chances: true, mains: true, recon: true, strikes: true, cmd_hud: true, counter_battery: true, fob_advisor: true, heli_lz: true, fob_supply: true, telemetry: true, raas_probes: true, ticket_forecast: true, ..none },
        Lens::Mortar => Bundle { flags: true, mortar_ranges: true, mortar_cone: true, counter_battery: true, mortar_open: true, telemetry: true, ..none },
        Lens::Armor => Bundle { flags: true, threats: true, emplacement_reach: true, defilade: true, heli_lz: true, pin_vehicles: true, telemetry: true, route_avoid_threats: true, ..none },
        Lens::FobHunt => Bundle { flags: true, mains: true, recon: true, hab_proxy: true, fob_supply: true, hunts: true, model_lens: true, ..none },
        Lens::Model => Bundle { flags: true, model_lens: true, explain: true, telemetry: true, ..none },
    }
}

impl Live {
    /// Switch to `l`: set every overlay it manages, and remember it in the settings.
    pub(super) fn apply_lens(&mut self, l: Lens, settings: &mut Settings) {
        let b = bundle(l);
        settings.show_rollout = b.rollout;
        settings.show_flags = b.flags;
        settings.show_lanes = b.lanes;
        settings.show_next_chances = b.next_chances;
        settings.show_mains = b.mains;
        settings.show_recon_gaps = b.recon;
        settings.show_threat_rings = b.threats;
        settings.show_hab_proxy = b.hab_proxy;
        settings.show_fob_advisor = b.fob_advisor;
        settings.show_rally_advisor = b.rally_advisor;
        settings.show_heli_lz = b.heli_lz;
        settings.show_fob_supply = b.fob_supply;
        settings.show_commander_strikes = b.strikes;
        settings.pin_commander_hud = b.cmd_hud;
        settings.show_telemetry_strip = b.telemetry;
        settings.show_emplacement_reach = b.emplacement_reach;
        settings.show_defilade = b.defilade;
        settings.show_model_lens = b.model_lens;
        settings.mortar_show_ranges = b.mortar_ranges;
        settings.mortar_show_cone = b.mortar_cone;
        settings.show_counter_battery = b.counter_battery;
        settings.pin_vehicles = b.pin_vehicles;
        settings.show_raas_probes = b.raas_probes;
        settings.show_ticket_forecast = b.ticket_forecast;
        settings.route_avoid_threats = b.route_avoid_threats;
        self.route.avoid_threats = b.route_avoid_threats;
        if !self.session.state.route.is_empty() {
            self.session.state.route.avoid_threats = b.route_avoid_threats;
        }
        self.show_hunts = b.hunts;
        self.mortar_open = b.mortar_open;
        if b.explain {
            self.enter_model_lens();
        } else {
            self.close_lens();
        }
        settings.lens = Some(l);
    }

    /// The Lens row at the top of the View panel: six buttons, Reset, and a note on the active one.
    pub(super) fn lens_picker(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        ui.label(RichText::new("Tactical Lens").strong());
        ui.horizontal_wrapped(|ui| {
            for l in Lens::ALL {
                if ui.selectable_label(settings.lens == Some(l), l.label()).on_hover_text(l.blurb()).clicked() {
                    self.apply_lens(l, settings);
                }
            }
        });
        if let Some(l) = settings.lens {
            ui.horizontal(|ui| {
                if ui.small_button("Reset Lens").on_hover_text("Put this Lens's default overlays back").clicked() {
                    self.apply_lens(l, settings);
                }
                if ui.small_button("Clear").on_hover_text("Drop the Lens and keep the overlays as they are").clicked() {
                    settings.lens = None;
                }
            });
            ui.label(RichText::new(l.blurb()).size(11.0).color(style::TEXT_DIM));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_lenses_have_distinct_bundles() {
        for (i, a) in Lens::ALL.iter().enumerate() {
            for b in &Lens::ALL[i + 1..] {
                assert_ne!(bundle(*a), bundle(*b), "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn only_squad_leader_and_commander_show_scout_points() {
        for l in Lens::ALL {
            let want = matches!(l, Lens::SquadLeader | Lens::Commander);
            assert_eq!(bundle(l).raas_probes, want, "{l:?}");
            assert_eq!(bundle(l).ticket_forecast, want, "{l:?}");
        }
    }

    #[test]
    fn only_the_squad_leader_lens_shows_the_rally_advisor() {
        assert!(bundle(Lens::SquadLeader).rally_advisor);
        assert_eq!(Lens::ALL.iter().filter(|l| bundle(**l).rally_advisor).count(), 1);
    }

    #[test]
    fn commander_and_fob_hunt_lenses_show_fob_supply() {
        assert!(bundle(Lens::Commander).fob_supply && bundle(Lens::FobHunt).fob_supply);
        assert!(!bundle(Lens::SquadLeader).fob_supply && !bundle(Lens::Armor).fob_supply);
    }

    #[test]
    fn mortar_lens_opens_the_calculator_and_rings() {
        let b = bundle(Lens::Mortar);
        assert!(b.mortar_open && b.mortar_ranges && b.mortar_cone);
        assert!(!bundle(Lens::SquadLeader).mortar_open);
    }

    #[test]
    fn the_mortar_and_commander_lenses_show_counter_battery_origins() {
        assert!(bundle(Lens::Mortar).counter_battery && bundle(Lens::Commander).counter_battery);
        assert!(!bundle(Lens::Armor).counter_battery && !bundle(Lens::Model).counter_battery);
    }

    #[test]
    fn armor_and_squad_leader_lenses_enable_threat_avoiding_routes() {
        assert!(bundle(Lens::Armor).route_avoid_threats);
        assert!(bundle(Lens::SquadLeader).route_avoid_threats);
        assert!(!bundle(Lens::Mortar).route_avoid_threats);
        assert!(!bundle(Lens::Model).route_avoid_threats);
    }
}
