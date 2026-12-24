//! Matches written by old versions must keep opening: the homeserver's backups are only worth something if
//! they do. The files in `saves/` are made up, with one mark of every kind, and were written by the version
//! in their name. When a release changes how matches are saved, add a file; never edit the old ones.

use squadprob_core::session::{MarkKind, OutcomeKind, Session, Side};

fn load(name: &str, json: &str) -> Session {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("a match saved by {name} no longer opens: {e}"))
}

#[test]
fn matches_saved_by_old_versions_open_in_full() {
    for (name, json) in [("v2.0.0-alpha.18", include_str!("saves/v2.0.0-alpha.18.json")), ("v4.1.1", include_str!("saves/v4.1.1.json"))] {
        let s = load(name, json);
        assert_eq!((s.layer.as_str(), s.my_team, s.team1.unit.as_deref()), ("Narva_RAAS_v1", 1, Some("USA")), "{name}");
        for kind in MarkKind::ALL {
            assert!(s.state.marks.iter().any(|m| m.kind == kind), "{name}: the {kind:?} mark is gone");
        }
        let m = &s.state.marks[0];
        assert_eq!((m.x, m.y, m.t, m.count, m.heading, m.end, m.kills.len()), (10.0, 20.0, 30.0, 3, Some(1.0), Some(90.0), 1), "{name}");
        assert_eq!(s.state.flag_events.len(), 1, "{name}");
        assert_eq!(s.state.outcomes.len(), 3, "{name}");
        assert!(matches!(s.state.outcomes[2].kind, OutcomeKind::MatchResult { winner: Side::Mine, tickets_left: Some(5) }), "{name}");
        assert!(s.is_real(), "{name}: still counts as played");
    }
    // plans came in v3.4.0
    assert_eq!(load("v4.1.1", include_str!("saves/v4.1.1.json")).plans.list.len(), 1);
}
