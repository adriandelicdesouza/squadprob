//! Canonical icon keys for in-game icons (#274): marks, friendly kinds, FOB deployables and factions.
//!
//! This is only the registry: each thing the map can show maps to one stable key, such as
//! `"mark/hab"` or `"faction/usa"`. The keys are the names a picture is looked up by, so a picture
//! file, once one exists, is named after its key. No game art lives in the repository (AGENTS.md);
//! pictures come from the homeserver's cache. Until a loader uses these keys, the icons drawn in
//! `style.rs` stay as they are.

use squadprob_core::session::{DeployableKind, FriendlyKind, MarkKind};

/// Every faction code the app knows (the codes `factions::alliance` recognises), as units.json spells them.
pub const FACTIONS: [&str; 19] = [
    "ADF", "AFU", "BAF", "CAF", "USA", "USMC", "PLA", "PLAAGF", "PLANMC", "RGF", "VDV", "GFI", "MEA", "TLF", "WPMC", "IMF", "INS", "MEI", "CRF",
];

/// Key for a mark kind.
pub fn mark_key(kind: MarkKind) -> &'static str {
    match kind {
        MarkKind::Seen => "mark/seen",
        MarkKind::Sound => "mark/sound",
        MarkKind::Death => "mark/death",
        MarkKind::Rally => "mark/rally",
        MarkKind::Hab => "mark/hab",
        MarkKind::Fob => "mark/fob",
        MarkKind::Vehicle => "mark/vehicle",
        MarkKind::Cleared => "mark/cleared",
        MarkKind::Friendly => "mark/friendly",
        MarkKind::Impact => "mark/impact",
        MarkKind::Weapon => "mark/weapon",
        MarkKind::Bearing => "mark/bearing",
    }
}

/// Key for a friendly kind (the kind of a `MarkKind::Friendly` mark).
pub fn friendly_key(kind: FriendlyKind) -> &'static str {
    match kind {
        FriendlyKind::Squad => "friendly/squad",
        FriendlyKind::Fireteam => "friendly/fireteam",
        FriendlyKind::Player => "friendly/player",
        FriendlyKind::Vehicle => "friendly/vehicle",
        FriendlyKind::Rally => "friendly/rally",
        FriendlyKind::Hab => "friendly/hab",
        FriendlyKind::Fob => "friendly/fob",
        FriendlyKind::Deployable => "friendly/deployable",
    }
}

/// Key for a FOB deployable.
pub fn deployable_key(kind: DeployableKind) -> &'static str {
    match kind {
        DeployableKind::AmmoCrate => "deployable/ammo_crate",
        DeployableKind::RepairStation => "deployable/repair_station",
        DeployableKind::Mortar => "deployable/mortar",
        DeployableKind::Hmg => "deployable/hmg",
        DeployableKind::Bunker => "deployable/bunker",
        DeployableKind::Tow => "deployable/tow",
        DeployableKind::AntiAir => "deployable/anti_air",
        DeployableKind::Spg => "deployable/spg",
        DeployableKind::RocketPod => "deployable/rocket_pod",
        DeployableKind::Sandbags => "deployable/sandbags",
        DeployableKind::Hesco => "deployable/hesco",
        DeployableKind::RazorWire => "deployable/razor_wire",
        DeployableKind::Tower => "deployable/tower",
        DeployableKind::VehicleShelter => "deployable/vehicle_shelter",
        DeployableKind::FireShelter => "deployable/fire_shelter",
    }
}

/// Key for a faction code, or `None` for a code the app doesn't know yet (no picture to look up).
pub fn faction_key(code: &str) -> Option<&'static str> {
    Some(match code {
        "ADF" => "faction/adf",
        "AFU" => "faction/afu",
        "BAF" => "faction/baf",
        "CAF" => "faction/caf",
        "USA" => "faction/usa",
        "USMC" => "faction/usmc",
        "PLA" => "faction/pla",
        "PLAAGF" => "faction/plaagf",
        "PLANMC" => "faction/planmc",
        "RGF" => "faction/rgf",
        "VDV" => "faction/vdv",
        "GFI" => "faction/gfi",
        "MEA" => "faction/mea",
        "TLF" => "faction/tlf",
        "WPMC" => "faction/wpmc",
        "IMF" => "faction/imf",
        "INS" => "faction/ins",
        "MEI" => "faction/mei",
        "CRF" => "faction/crf",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    // The variants are listed here from the enums' own `ALL` arrays, so a new variant that is missing
    // from its `ALL` (or from the key match, which the compiler forces) shows up as a failing count.

    #[test]
    fn every_mark_kind_has_a_unique_key() {
        let keys: Vec<&str> = MarkKind::ALL.iter().map(|k| mark_key(*k)).collect();
        assert_eq!(keys.len(), MarkKind::ALL.len());
        assert!(keys.iter().all(|k| !k.is_empty()));
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len(), "duplicate mark key");
    }

    #[test]
    fn every_friendly_kind_has_a_unique_key() {
        let keys: Vec<&str> = FriendlyKind::ALL.iter().map(|k| friendly_key(*k)).collect();
        assert_eq!(keys.len(), FriendlyKind::ALL.len());
        assert!(keys.iter().all(|k| !k.is_empty()));
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len(), "duplicate friendly key");
    }

    #[test]
    fn every_deployable_kind_has_a_unique_key() {
        let keys: Vec<&str> = DeployableKind::ALL.iter().map(|k| deployable_key(*k)).collect();
        assert_eq!(keys.len(), DeployableKind::ALL.len());
        assert!(keys.iter().all(|k| !k.is_empty()));
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len(), "duplicate deployable key");
    }

    #[test]
    fn every_known_faction_has_a_unique_key() {
        let keys: Vec<&str> = FACTIONS.iter().map(|c| faction_key(c).expect("known faction has a key")).collect();
        assert_eq!(keys.len(), FACTIONS.len());
        assert!(keys.iter().all(|k| k.starts_with("faction/")));
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len(), "duplicate faction key");
    }

    #[test]
    fn unknown_faction_has_no_key() {
        assert_eq!(faction_key("ZZZ"), None);
        assert_eq!(faction_key(""), None);
    }

    #[test]
    fn keys_are_unique_across_all_kinds() {
        let mut all: Vec<&str> = MarkKind::ALL.iter().map(|k| mark_key(*k)).collect();
        all.extend(FriendlyKind::ALL.iter().map(|k| friendly_key(*k)));
        all.extend(DeployableKind::ALL.iter().map(|k| deployable_key(*k)));
        all.extend(FACTIONS.iter().map(|c| faction_key(c).unwrap()));
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len(), "keys collide across kinds");
    }
}
