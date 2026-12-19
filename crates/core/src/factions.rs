//! Faction voting (#103). Since Squad 7.2 a layer has no fixed matchup: after the layer vote each
//! team votes for one of the factions (and a unit of it) that the layer allows for that team.
//! Legacy layers still pin one setup per team, so those keep a fixed matchup.
//!
//! Matchup rule used here: a faction never faces itself, and two factions of the same alliance
//! (BLUFOR, PAC, REDFOR) never face each other. Independent factions can face anyone.

use crate::data::{Layer, Units};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alliance {
    Blufor,
    Pac,
    Redfor,
    Independent,
    /// A faction code we don't know yet (new faction in the data): no restriction.
    Unknown,
}

impl Alliance {
    pub fn label(self) -> &'static str {
        match self {
            Alliance::Blufor => "BLUFOR",
            Alliance::Pac => "PAC",
            Alliance::Redfor => "REDFOR",
            Alliance::Independent => "Independent",
            Alliance::Unknown => "?",
        }
    }
}

/// The alliance of a faction code as units.json spells it.
pub fn alliance(code: &str) -> Alliance {
    match code {
        "ADF" | "AFU" | "BAF" | "CAF" | "USA" | "USMC" => Alliance::Blufor,
        "PLA" | "PLAAGF" | "PLANMC" => Alliance::Pac,
        "RGF" | "VDV" => Alliance::Redfor,
        "GFI" | "MEA" | "TLF" | "WPMC" | "IMF" | "INS" | "MEI" | "CRF" => Alliance::Independent,
        _ => Alliance::Unknown,
    }
}

/// Whether the two factions can be voted onto opposite teams.
pub fn can_face(a: &str, b: &str) -> bool {
    if a == b {
        return false;
    }
    let (x, y) = (alliance(a), alliance(b));
    x != y || matches!(x, Alliance::Independent | Alliance::Unknown)
}

/// Why `a` can't face `b`, for a tooltip; None when it can.
pub fn clash_reason(a: &str, b: &str) -> Option<String> {
    if a == b {
        Some(format!("{a} can't face itself"))
    } else if !can_face(a, b) {
        Some(format!(
            "{a} and {b} are both {}, and one alliance never faces itself",
            alliance(a).label()
        ))
    } else {
        None
    }
}

/// The faction codes `team` may vote for on this layer, sorted, from its allowed units plus the default.
pub fn team_factions(layer: &Layer, units: &Units, team: u8) -> Vec<String> {
    let mut out: Vec<String> = layer
        .allowed_units(team)
        .iter()
        .map(|s| s.as_str())
        .chain(layer.default_unit(team))
        .filter_map(|id| units.get(id))
        .map(|u| u.faction.clone().unwrap_or_else(|| "?".into()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// True when either team has more than one faction to vote for.
pub fn is_vote(layer: &Layer, units: &Units) -> bool {
    team_factions(layer, units, 1).len() > 1 || team_factions(layer, units, 2).len() > 1
}

/// Every allowed (team 1, team 2) faction pair on this layer.
pub fn matchups(layer: &Layer, units: &Units) -> Vec<(String, String)> {
    let t2 = team_factions(layer, units, 2);
    let mut out = Vec::new();
    for a in team_factions(layer, units, 1) {
        for b in t2.iter().filter(|b| can_face(&a, b)) {
            out.push((a.clone(), b.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Unit;
    use std::collections::HashMap;

    fn unit(id: &str, f: &str) -> (String, Unit) {
        (
            id.into(),
            Unit {
                id: id.into(),
                faction: Some(f.into()),
                faction_name: None,
                name: None,
                kind: None,
                vehicles: vec![],
            },
        )
    }

    fn layer(t1: &[&str], t2: &[&str]) -> Layer {
        let mut l: Layer = serde_json::from_str(
            r#"{"rawName":"X","name":"X","gamemode":"RAAS","variant":"v","slots":[]}"#,
        )
        .unwrap();
        l.units
            .insert("1".into(), t1.iter().map(|s| s.to_string()).collect());
        l.units
            .insert("2".into(), t2.iter().map(|s| s.to_string()).collect());
        l
    }

    #[test]
    fn rule() {
        assert!(!can_face("USA", "USA"));
        assert!(!can_face("USA", "BAF"));
        assert!(!can_face("RGF", "VDV"));
        assert!(!can_face("PLA", "PLANMC"));
        assert!(can_face("USA", "RGF"));
        assert!(can_face("PLA", "RGF"));
        assert!(can_face("TLF", "GFI"));
        assert!(can_face("USA", "TLF"));
        assert!(can_face("NEW", "NEWER"));
        assert!(clash_reason("USA", "ADF").is_some());
        assert!(clash_reason("USA", "VDV").is_none());
    }

    #[test]
    fn vote_layer() {
        let units: Units = HashMap::from([
            unit("a", "USA"),
            unit("b", "BAF"),
            unit("c", "RGF"),
            unit("d", "TLF"),
            unit("e", "USA"),
        ]);
        let l = layer(&["a", "b", "c", "d", "e"], &["a", "b", "c", "d", "e"]);
        assert_eq!(
            team_factions(&l, &units, 1),
            vec!["BAF", "RGF", "TLF", "USA"]
        );
        assert!(is_vote(&l, &units));
        // 4x4 = 16, minus 4 mirrors, minus USA/BAF both ways = 10
        assert_eq!(matchups(&l, &units).len(), 10);
        let fixed = layer(&["a"], &["c"]);
        assert!(!is_vote(&fixed, &units));
        assert_eq!(
            matchups(&fixed, &units),
            vec![("USA".to_string(), "RGF".to_string())]
        );
    }
}
