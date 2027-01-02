//! Layer scrim playbook (#491): what happened on one layer across several played matches. Marks are
//! sliced into time windows so the heat-trails of the opening, the midgame and the late game can be
//! compared, and matches are grouped by how they opened (which way the first FOB went from the main).
//!
//! Only matches that were played count (`Session::is_real`): test, scenario and unstarted matches
//! say nothing about real enemies. Positions are map metres, times are match seconds.

use crate::session::{FriendlyKind, Mark, MarkKind, OutcomeKind, Session, Side};

/// Fewest played matches on a layer before a playbook means anything.
pub const MIN_MATCHES: usize = 2;

/// An opening FOB counts when it went down before this match time (s).
pub const OPENING_END: f32 = 300.0;

/// A slice of match time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeWindow {
    /// 0 to 5 minutes.
    #[default]
    Opening,
    /// 5 to 12 minutes.
    Midgame,
    /// 12 to 25 minutes.
    Late,
}

impl TimeWindow {
    pub const ALL: [TimeWindow; 3] = [TimeWindow::Opening, TimeWindow::Midgame, TimeWindow::Late];
    pub fn label(self) -> &'static str {
        match self {
            TimeWindow::Opening => "Opening",
            TimeWindow::Midgame => "Midgame",
            TimeWindow::Late => "Late",
        }
    }
    /// "0-5 min" and so on.
    pub fn minutes(self) -> &'static str {
        match self {
            TimeWindow::Opening => "0-5 min",
            TimeWindow::Midgame => "5-12 min",
            TimeWindow::Late => "12-25 min",
        }
    }
    /// Match seconds, start inclusive and end exclusive.
    pub fn secs(self) -> (f32, f32) {
        match self {
            TimeWindow::Opening => (0.0, 300.0),
            TimeWindow::Midgame => (300.0, 720.0),
            TimeWindow::Late => (720.0, 1500.0),
        }
    }
    pub fn contains(self, t: f32) -> bool {
        let (a, b) = self.secs();
        t >= a && t < b
    }
}

/// Which matches the playbook uses, by how they ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutcomeFilter {
    #[default]
    All,
    Wins,
    Losses,
}

impl OutcomeFilter {
    pub const ALL: [OutcomeFilter; 3] = [OutcomeFilter::All, OutcomeFilter::Wins, OutcomeFilter::Losses];
    pub fn label(self) -> &'static str {
        match self {
            OutcomeFilter::All => "All",
            OutcomeFilter::Wins => "Wins",
            OutcomeFilter::Losses => "Losses",
        }
    }
    /// A match with no result logged only passes `All`.
    pub fn keeps(self, won: Option<bool>) -> bool {
        match self {
            OutcomeFilter::All => true,
            OutcomeFilter::Wins => won == Some(true),
            OutcomeFilter::Losses => won == Some(false),
        }
    }
}

/// Whether we won: the last match result logged. None when no result was logged.
pub fn won(s: &Session) -> Option<bool> {
    s.state
        .outcomes
        .iter()
        .filter_map(|o| match &o.kind {
            OutcomeKind::MatchResult { winner, .. } => Some((o.t, *winner == Side::Mine)),
            _ => None,
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, w)| w)
}

/// Played matches on `layer`, the ones the playbook can use.
pub fn real_count(sessions: &[Session], layer: &str) -> usize {
    sessions.iter().filter(|s| s.layer == layer && s.is_real()).count()
}

/// Whether the layer has enough played matches for a playbook.
pub fn enough(sessions: &[Session], layer: &str) -> bool {
    real_count(sessions, layer) >= MIN_MATCHES
}

/// A place on the map from one match.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    /// Match seconds.
    pub t: f32,
    /// The team (1 or 2) the mark belongs to: the FOB's owner, or the side that was seen.
    pub team: u8,
}

/// Eight compass sectors; north is up the map, y grows south.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Dir8 {
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    NW,
}

impl Dir8 {
    pub fn label(self) -> &'static str {
        match self {
            Dir8::N => "north",
            Dir8::NE => "north-east",
            Dir8::E => "east",
            Dir8::SE => "south-east",
            Dir8::S => "south",
            Dir8::SW => "south-west",
            Dir8::W => "west",
            Dir8::NW => "north-west",
        }
    }
    /// The sector of the way from (fx, fy) to (tx, ty).
    pub fn of(fx: f32, fy: f32, tx: f32, ty: f32) -> Dir8 {
        let (dx, dy) = (tx - fx, ty - fy);
        // clockwise from north, y grows south
        let deg = dx.atan2(-dy).to_degrees().rem_euclid(360.0);
        match ((deg + 22.5) / 45.0).floor() as i32 % 8 {
            0 => Dir8::N,
            1 => Dir8::NE,
            2 => Dir8::E,
            3 => Dir8::SE,
            4 => Dir8::S,
            5 => Dir8::SW,
            6 => Dir8::W,
            _ => Dir8::NW,
        }
    }
}

/// How a match opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Opening {
    /// Our first FOB went this way from our main.
    Fob(Dir8),
    /// No FOB of ours in the opening.
    NoFob,
    /// The layer has no main to measure from.
    Unknown,
}

impl Opening {
    pub fn label(self) -> String {
        match self {
            Opening::Fob(d) => format!("FOB {} of main", d.label()),
            Opening::NoFob => "No FOB in the opening".into(),
            Opening::Unknown => "Opening unknown".into(),
        }
    }
}

/// Matches that opened the same way.
#[derive(Debug, Clone, PartialEq)]
pub struct OpeningPattern {
    pub opening: Opening,
    pub matches: usize,
    pub wins: usize,
    pub losses: usize,
    /// Average match time of the first contact (s), over the matches that had one.
    pub avg_first_contact: Option<f32>,
}

impl OpeningPattern {
    /// Wins over matches with a result. None when none had one.
    pub fn win_rate(&self) -> Option<f32> {
        let n = self.wins + self.losses;
        (n > 0).then(|| self.wins as f32 / n as f32)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlaybookSummary {
    pub layer: String,
    /// The team the viewer plays; "ours" in the text and on the map.
    pub my_team: u8,
    pub window: TimeWindow,
    pub filter: OutcomeFilter,
    /// Matches that went in, after the outcome filter.
    pub matches: usize,
    pub wins: usize,
    pub losses: usize,
    pub fobs: Vec<Spot>,
    pub habs: Vec<Spot>,
    /// Every enemy contact in the window.
    pub contacts: Vec<Spot>,
    /// Where each match's first contact was, when it fell in the window.
    pub first_contacts: Vec<Spot>,
    pub patterns: Vec<OpeningPattern>,
}

impl PlaybookSummary {
    pub fn is_empty(&self) -> bool {
        self.matches == 0
    }
    pub fn win_rate(&self) -> Option<f32> {
        let n = self.wins + self.losses;
        (n > 0).then(|| self.wins as f32 / n as f32)
    }
    pub fn ours(&self, s: &Spot) -> bool {
        s.team == self.my_team
    }
}

/// (is a FOB, is a HAB, owner) for the marks that stand for a spawn.
fn spawn_of(m: &Mark, s: &Session) -> Option<(bool, u8)> {
    match (m.kind, m.friendly) {
        (MarkKind::Fob, _) => Some((true, s.enemy_team())),
        (MarkKind::Hab, _) => Some((false, s.enemy_team())),
        (MarkKind::Friendly, Some(FriendlyKind::Fob)) => Some((true, s.my_team)),
        (MarkKind::Friendly, Some(FriendlyKind::Hab)) => Some((false, s.my_team)),
        _ => None,
    }
}

/// The earliest enemy contact of a match.
pub fn first_contact(s: &Session) -> Option<Spot> {
    s.state
        .marks
        .iter()
        .filter(|m| m.kind.is_contact())
        .min_by(|a, b| a.t.total_cmp(&b.t))
        .map(|m| Spot { x: m.x, y: m.y, t: m.t, team: s.enemy_team() })
}

/// How a match opened. `mains` are the two mains, team 1 then team 2, from the layer.
pub fn opening_of(s: &Session, mains: [Option<(f32, f32)>; 2]) -> Opening {
    let Some((mx, my)) = mains[(s.my_team.clamp(1, 2) - 1) as usize] else {
        return Opening::Unknown;
    };
    let first = s
        .state
        .marks
        .iter()
        .filter(|m| m.t < OPENING_END && m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Fob))
        .min_by(|a, b| a.t.total_cmp(&b.t));
    match first {
        Some(m) => Opening::Fob(Dir8::of(mx, my, m.x, m.y)),
        None => Opening::NoFob,
    }
}

/// Put the played matches on `layer` together. `my_team` is the viewer's side, so the map draws it blue.
pub fn aggregate(sessions: &[Session], layer: &str, mains: [Option<(f32, f32)>; 2], window: TimeWindow, filter: OutcomeFilter, my_team: u8) -> PlaybookSummary {
    let mut out = PlaybookSummary { layer: layer.into(), my_team, window, filter, ..Default::default() };
    // per opening: matches, wins, losses, first-contact times
    let mut groups: Vec<(Opening, usize, usize, usize, Vec<f32>)> = Vec::new();
    for s in sessions.iter().filter(|s| s.layer == layer && s.is_real()) {
        let w = won(s);
        if !filter.keeps(w) {
            continue;
        }
        out.matches += 1;
        match w {
            Some(true) => out.wins += 1,
            Some(false) => out.losses += 1,
            None => {}
        }
        for m in s.state.marks.iter().filter(|m| window.contains(m.t)) {
            if let Some((fob, team)) = spawn_of(m, s) {
                let spot = Spot { x: m.x, y: m.y, t: m.t, team };
                if fob {
                    out.fobs.push(spot);
                } else {
                    out.habs.push(spot);
                }
            } else if m.kind.is_contact() {
                out.contacts.push(Spot { x: m.x, y: m.y, t: m.t, team: s.enemy_team() });
            }
        }
        let fc = first_contact(s);
        if let Some(f) = fc.filter(|f| window.contains(f.t)) {
            out.first_contacts.push(f);
        }
        let op = opening_of(s, mains);
        let i = match groups.iter().position(|g| g.0 == op) {
            Some(i) => i,
            None => {
                groups.push((op, 0, 0, 0, Vec::new()));
                groups.len() - 1
            }
        };
        let g = &mut groups[i];
        g.1 += 1;
        match w {
            Some(true) => g.2 += 1,
            Some(false) => g.3 += 1,
            None => {}
        }
        if let Some(f) = fc {
            g.4.push(f.t);
        }
    }
    out.patterns = groups
        .into_iter()
        .map(|(opening, matches, wins, losses, fc)| OpeningPattern {
            opening,
            matches,
            wins,
            losses,
            avg_first_contact: (!fc.is_empty()).then(|| fc.iter().sum::<f32>() / fc.len() as f32),
        })
        .collect();
    out.patterns.sort_by(|a, b| b.matches.cmp(&a.matches).then(a.opening.cmp(&b.opening)));
    out
}

/// Spots binned into square cells: the cell centre of the spots' mean and how many fell in, biggest first.
pub fn clusters(spots: &[Spot], cell: f32) -> Vec<(f32, f32, usize)> {
    let cell = cell.max(1.0);
    let mut bins: Vec<((i32, i32), f32, f32, usize)> = Vec::new();
    for s in spots {
        let k = ((s.x / cell).floor() as i32, (s.y / cell).floor() as i32);
        match bins.iter_mut().find(|b| b.0 == k) {
            Some(b) => {
                b.1 += s.x;
                b.2 += s.y;
                b.3 += 1;
            }
            None => bins.push((k, s.x, s.y, 1)),
        }
    }
    let mut v: Vec<(f32, f32, usize)> = bins.into_iter().map(|(_, x, y, n)| (x / n as f32, y / n as f32, n)).collect();
    v.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.total_cmp(&b.0)).then(a.1.total_cmp(&b.1)));
    v
}

fn mmss(t: f32) -> String {
    let t = t.max(0.0).round() as u32;
    format!("{}:{:02}", t / 60, t % 60)
}

fn pct(r: Option<f32>) -> String {
    r.map_or("n/a".into(), |r| format!("{:.0}%", r * 100.0))
}

/// The playbook as Markdown, for a stratbook.
pub fn format_playbook_markdown(p: &PlaybookSummary) -> String {
    const CELL: f32 = 150.0;
    const TOP: usize = 5;
    let mut o = String::new();
    o.push_str(&format!("# Scrim playbook: {}\n\n", p.layer));
    o.push_str(&format!(
        "- Window: {} ({})\n- Matches: {} ({})\n- Won {}, lost {}, win rate {}\n\n",
        p.window.label(),
        p.window.minutes(),
        p.matches,
        p.filter.label().to_lowercase(),
        p.wins,
        p.losses,
        pct(p.win_rate())
    ));
    if p.is_empty() {
        o.push_str("No played matches fit this filter.\n");
        return o;
    }
    o.push_str("## Openings\n\n");
    for pat in &p.patterns {
        o.push_str(&format!(
            "- {}: {} match{}, win rate {}, first contact at {}\n",
            pat.opening.label(),
            pat.matches,
            if pat.matches == 1 { "" } else { "es" },
            pct(pat.win_rate()),
            pat.avg_first_contact.map_or("n/a".into(), mmss)
        ));
    }
    let section = |o: &mut String, title: &str, spots: Vec<Spot>| {
        o.push_str(&format!("\n## {title}\n\n"));
        if spots.is_empty() {
            o.push_str("- None\n");
        }
        for (x, y, n) in clusters(&spots, CELL).into_iter().take(TOP) {
            o.push_str(&format!("- ({x:.0}, {y:.0}) m: {n}\n"));
        }
    };
    let by = |spots: &[Spot], ours: bool| spots.iter().copied().filter(|s| p.ours(s) == ours).collect::<Vec<_>>();
    section(&mut o, "Our FOBs", by(&p.fobs, true));
    section(&mut o, "Enemy FOBs", by(&p.fobs, false));
    section(&mut o, "Our HABs", by(&p.habs, true));
    section(&mut o, "Enemy HABs", by(&p.habs, false));
    section(&mut o, "Our contacts", by(&p.contacts, true));
    section(&mut o, "Enemy contacts", by(&p.contacts, false));
    section(&mut o, "First contacts", p.first_contacts.clone());
    o.push_str("\nPositions are metres from the map's north-west corner (x east, y south). Spots are binned in 150 m cells.\n");
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Origin, Outcome, Snapshot};

    // team 1's main is at (1000, 1000), team 2's far east
    const MAINS: [Option<(f32, f32)>; 2] = [Some((1000.0, 1000.0)), Some((4000.0, 1000.0))];

    fn mark(id: u64, kind: MarkKind, x: f32, y: f32, t: f32) -> Mark {
        Mark::new(id, kind, x, y, t)
    }
    fn our_fob(id: u64, x: f32, y: f32, t: f32) -> Mark {
        let mut m = mark(id, MarkKind::Friendly, x, y, t);
        m.friendly = Some(FriendlyKind::Fob);
        m
    }
    fn result(s: &mut Session, win: bool, t: f32) {
        let id = s.alloc_id();
        s.state.outcomes.push(Outcome {
            id,
            t,
            kind: OutcomeKind::MatchResult { winner: if win { Side::Mine } else { Side::Enemy }, tickets_left: None },
            logged_at: 0,
            snapshot: Snapshot::default(),
            at: None,
            units: vec![],
        });
    }
    fn played(id: &str, win: Option<bool>, marks: Vec<Mark>) -> Session {
        let mut s = Session::new(id.into(), "Layer_A", "v1", 1, [None, None], 5);
        s.state.marks = marks;
        if let Some(w) = win {
            result(&mut s, w, 1200.0);
        }
        s
    }
    fn two() -> Vec<Session> {
        vec![
            played(
                "a",
                Some(true),
                vec![our_fob(1, 1000.0, 400.0, 100.0), mark(2, MarkKind::Seen, 2000.0, 900.0, 200.0), mark(3, MarkKind::Fob, 3800.0, 1000.0, 400.0)],
            ),
            played(
                "b",
                Some(false),
                vec![our_fob(1, 1500.0, 1000.0, 120.0), mark(2, MarkKind::Seen, 2200.0, 950.0, 400.0), mark(3, MarkKind::Hab, 3900.0, 1000.0, 800.0)],
            ),
        ]
    }

    #[test]
    fn test_unstarted_and_other_layer_matches_are_left_out() {
        let mut v = two();
        let mut test = played("t", Some(true), vec![mark(1, MarkKind::Seen, 1.0, 1.0, 10.0)]);
        test.excluded = true;
        let mut plan = played("p", None, vec![mark(1, MarkKind::Seen, 1.0, 1.0, 10.0)]);
        plan.origin = Origin::Planning; // clock never started
        let mut other = played("o", Some(true), vec![mark(1, MarkKind::Seen, 1.0, 1.0, 10.0)]);
        other.layer = "Layer_B".into();
        v.extend([test, plan, other]);
        assert_eq!(real_count(&v, "Layer_A"), 2);
        assert!(enough(&v, "Layer_A"));
        assert!(!enough(&v[..1], "Layer_A"));
        let p = aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::All, 1);
        assert_eq!(p.matches, 2);
        assert_eq!(p.contacts.len(), 1); // only match a's contact falls in 0-5 min
    }

    #[test]
    fn marks_are_sliced_into_windows_and_split_by_side() {
        let v = two();
        let open = aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::All, 1);
        assert_eq!(open.fobs.len(), 2, "both our FOBs, the enemy's came at 400 s");
        assert!(open.fobs.iter().all(|s| open.ours(s)));
        assert!(open.habs.is_empty());
        let mid = aggregate(&v, "Layer_A", MAINS, TimeWindow::Midgame, OutcomeFilter::All, 1);
        assert_eq!(mid.fobs.len(), 1);
        assert!(!mid.ours(&mid.fobs[0]), "an enemy FOB belongs to team 2");
        assert_eq!(mid.fobs[0].team, 2);
        assert_eq!(mid.contacts.len(), 1);
        let late = aggregate(&v, "Layer_A", MAINS, TimeWindow::Late, OutcomeFilter::All, 1);
        assert_eq!(late.habs.len(), 1);
        // the window edges: 300 s is midgame, 720 s late, 1500 s past the end
        assert!(!TimeWindow::Opening.contains(300.0) && TimeWindow::Midgame.contains(300.0));
        assert!(TimeWindow::Late.contains(720.0) && !TimeWindow::Late.contains(1500.0));
        // viewed from team 2 the colours swap
        let other = aggregate(&v, "Layer_A", MAINS, TimeWindow::Midgame, OutcomeFilter::All, 2);
        assert!(other.ours(&other.fobs[0]));
    }

    #[test]
    fn wins_and_losses_filter_the_matches() {
        let mut v = two();
        v.push(played("c", None, vec![mark(1, MarkKind::Seen, 5.0, 5.0, 10.0)]));
        let all = aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::All, 1);
        assert_eq!((all.matches, all.wins, all.losses), (3, 1, 1));
        assert_eq!(all.win_rate(), Some(0.5));
        let w = aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::Wins, 1);
        assert_eq!((w.matches, w.wins, w.losses), (1, 1, 0));
        assert_eq!(w.fobs.len(), 1);
        let l = aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::Losses, 1);
        assert_eq!((l.matches, l.wins, l.losses), (1, 0, 1));
    }

    #[test]
    fn the_last_match_result_decides() {
        let mut s = played("a", Some(false), vec![]);
        result(&mut s, true, 1300.0);
        assert_eq!(won(&s), Some(true));
        assert_eq!(won(&played("b", None, vec![])), None);
    }

    #[test]
    fn compass_sectors_follow_the_map_axes() {
        // y grows south, so a smaller y is north
        assert_eq!(Dir8::of(0.0, 100.0, 0.0, 0.0), Dir8::N);
        assert_eq!(Dir8::of(0.0, 0.0, 100.0, 0.0), Dir8::E);
        assert_eq!(Dir8::of(0.0, 0.0, 0.0, 100.0), Dir8::S);
        assert_eq!(Dir8::of(100.0, 0.0, 0.0, 0.0), Dir8::W);
        assert_eq!(Dir8::of(0.0, 0.0, 100.0, 100.0), Dir8::SE);
        assert_eq!(Dir8::of(0.0, 0.0, -100.0, -100.0), Dir8::NW);
    }

    #[test]
    fn matches_are_grouped_by_opening() {
        let mut v = two();
        // a third match that opened like the first: FOB north of the main, a loss, first contact at 1:40
        v.push(played("c", Some(false), vec![our_fob(1, 1010.0, 300.0, 90.0), mark(2, MarkKind::Sound, 2000.0, 800.0, 100.0)]));
        // a fourth with no FOB until after the opening
        v.push(played("d", Some(true), vec![our_fob(1, 1000.0, 300.0, 600.0)]));
        let p = aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::All, 1);
        assert_eq!(p.patterns.len(), 3);
        let north = &p.patterns[0];
        assert_eq!(north.opening, Opening::Fob(Dir8::N));
        assert_eq!((north.matches, north.wins, north.losses), (2, 1, 1));
        assert_eq!(north.win_rate(), Some(0.5));
        // first contacts at 200 s and 100 s
        assert_eq!(north.avg_first_contact, Some(150.0));
        let east = p.patterns.iter().find(|g| g.opening == Opening::Fob(Dir8::E)).unwrap();
        assert_eq!((east.matches, east.avg_first_contact), (1, Some(400.0)));
        let none = p.patterns.iter().find(|g| g.opening == Opening::NoFob).unwrap();
        assert_eq!((none.matches, none.avg_first_contact), (1, None));
        // without mains nothing can be measured
        let q = aggregate(&v, "Layer_A", [None, None], TimeWindow::Opening, OutcomeFilter::All, 1);
        assert_eq!(q.patterns.len(), 1);
        assert_eq!(q.patterns[0].opening, Opening::Unknown);
    }

    #[test]
    fn dug_down_or_relocated_marks_are_kept() {
        let mut gone = our_fob(1, 1000.0, 400.0, 100.0);
        gone.removed = true;
        let v = vec![played("a", Some(true), vec![gone]), played("b", Some(true), vec![])];
        let p = aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::All, 1);
        assert_eq!(p.fobs.len(), 1);
        assert!(p.patterns.iter().any(|pat| pat.opening == Opening::Fob(Dir8::N)));
        let md = format_playbook_markdown(&p);
        assert!(md.contains("## Our FOBs\n\n- (1000, 400) m: 1\n"));
    }

    #[test]
    fn opposite_team_contacts_are_separated_by_ours_in_markdown() {
        let mut s1 = played("a", Some(true), vec![mark(1, MarkKind::Seen, 1200.0, 800.0, 100.0)]);
        s1.my_team = 1;
        let mut s2 = played("b", Some(false), vec![mark(1, MarkKind::Seen, 2200.0, 800.0, 100.0)]);
        s2.my_team = 2;
        let v = vec![s1, s2];
        // Viewing as team 1: s2's enemy contact (team 1) is ours; s1's enemy contact (team 2) is enemy.
        let p = aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::All, 1);
        let md = format_playbook_markdown(&p);
        assert!(md.contains("## Our contacts\n\n- (2200, 800) m: 1\n"), "{md}");
        assert!(md.contains("## Enemy contacts\n\n- (1200, 800) m: 1\n"), "{md}");
    }

    #[test]
    fn clusters_bin_and_rank_spots() {
        let sp = |x: f32, y: f32| Spot { x, y, t: 0.0, team: 1 };
        let c = clusters(&[sp(10.0, 10.0), sp(30.0, 50.0), sp(400.0, 400.0)], 150.0);
        assert_eq!(c, vec![(20.0, 30.0, 2), (400.0, 400.0, 1)]);
    }

    #[test]
    fn the_markdown_lists_openings_and_spots() {
        let v = two();
        let md = format_playbook_markdown(&aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::All, 1));
        assert!(md.starts_with("# Scrim playbook: Layer_A\n"));
        assert!(md.contains("- Window: Opening (0-5 min)"));
        assert!(md.contains("- Matches: 2 (all)"));
        assert!(md.contains("Won 1, lost 1, win rate 50%"));
        assert!(md.contains("- FOB north of main: 1 match, win rate 100%, first contact at 3:20"));
        assert!(md.contains("- FOB east of main: 1 match, win rate 0%, first contact at 6:40"));
        assert!(md.contains("## Our FOBs\n\n- (1000, 400) m: 1\n- (1500, 1000) m: 1\n"));
        assert!(md.contains("## Enemy FOBs\n\n- None\n"));
        let none = format_playbook_markdown(&aggregate(&v, "Layer_A", MAINS, TimeWindow::Opening, OutcomeFilter::Wins, 2));
        assert!(none.contains("Matches: 1 (wins)"));
        let empty = format_playbook_markdown(&aggregate(&[], "Layer_A", MAINS, TimeWindow::Late, OutcomeFilter::All, 1));
        assert!(empty.contains("No played matches fit this filter."));
    }
}
