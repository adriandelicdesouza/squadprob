//! Refining rule weights from logged outcomes (#172, #360).
//!
//! A logged outcome says where the enemy was at a moment. The model itself is asked how likely it
//! thought that place was, shortly before, from the marks and flags known then: the share of the
//! enemy it expected around the place. The weights are nudged toward those that would have given
//! the logged places a larger share, against a pull back to the hand-set defaults, so outcomes that
//! say nothing about the rules leave them about where they were.
//!
//! One match moves a weight by at most `MAX_STEP`, and no number of matches moves it past
//! `Rules::limits`. Each fit keeps the weights it started from, so an update can be undone.
//!
//! Pure computation, no I/O: the caller runs it off the UI thread.

use crate::field::{evaluate, ModelInput};
use crate::rules::Rules;
use crate::session::{MarkKind, Outcome, OutcomeKind, Session, Side};
use std::sync::Arc;

/// New outcomes that place the enemy a match needs before the weights are refitted (#342). Below this
/// nothing changes: a handful of entries is too few to move the weights without noise.
pub const MIN_OUTCOMES: usize = 8;

/// Most outcomes used in one fit (the latest ones), which bounds the work.
pub const MAX_OUTCOMES: usize = 40;

/// Largest move of a weight in one match, as a natural log ratio: about 10 %.
pub const MAX_STEP: f32 = 0.1;

/// The model is asked this long (s) before the outcome was logged, so the marks of the event itself
/// don't answer for it.
const LEAD: f32 = 30.0;

/// An outcome's place counts as the ground within this distance (m) of it.
const PLACE_R: f32 = 100.0;

/// Our own marks this close to the place of our loss are the thing that was lost (m).
const OWN_R: f32 = 100.0;

/// An enemy FOB's HABs and emplacements stand within this distance of its radio (m).
const FOB_R: f32 = 150.0;

/// Share of the enemy taken to be spread evenly over the map, so one place the model had ruled out
/// can't outweigh everything else.
const EVEN: f32 = 0.1;

/// How hard the defaults pull back, in outcomes. A guess: ten outcomes that a weight explains well
/// move it by about a quarter, spread over a few matches.
const PULL: f32 = 20.0;

/// Whether an outcome says where enemy infantry was. A match result doesn't (#342), and an enemy
/// vehicle is no evidence for the rules, which move infantry.
fn places_enemy(o: &Outcome) -> bool {
    o.at.is_some()
        && match &o.kind {
            OutcomeKind::SquadLost { .. } | OutcomeKind::FobLost { .. } => true,
            OutcomeKind::VehicleLost { side, .. } => *side == Side::Mine,
            OutcomeKind::MatchResult { .. } => false,
        }
}

/// The outcomes of a match that the weights can still learn from: they place the enemy, and no earlier
/// refit used them. None unless the match was played (not a scenario run, not an unstarted Planning
/// Tool match, #251) and there are at least `MIN_OUTCOMES`. The latest `MAX_OUTCOMES` when there are more.
pub fn new_outcomes(s: &Session) -> Option<Vec<&Outcome>> {
    if !s.is_real() {
        return None;
    }
    let mut out: Vec<&Outcome> = s.state.outcomes.iter().filter(|o| places_enemy(o) && !s.learned.contains(&o.id)).collect();
    if out.len() < MIN_OUTCOMES {
        return None;
    }
    out.sort_by(|a, b| a.t.total_cmp(&b.t));
    Some(out.split_off(out.len().saturating_sub(MAX_OUTCOMES)))
}

/// Records every outcome a refit could use as used, so that leaving the match again learns nothing new.
pub fn mark_learned(s: &mut Session) {
    let used: Vec<u64> = s.state.outcomes.iter().filter(|o| places_enemy(o) && !s.learned.contains(&o.id)).map(|o| o.id).collect();
    s.learned.extend(used);
}

/// One outcome ready to be scored: what the model knew shortly before, and where the enemy was.
struct Case {
    input: ModelInput,
    t: f32,
    /// Cells of the place.
    cells: Vec<usize>,
    /// The place's share of the ground infantry can stand on.
    even: f32,
}

impl Case {
    /// None when the place is off the map or nobody can stand there.
    fn new(base: &ModelInput, s: &Session, o: &Outcome) -> Option<Case> {
        let (x, y) = o.at?;
        let g = &base.grid;
        let near = |mx: f32, my: f32, r: f32| (mx - x).hypot(my - y) <= r;
        let ours_lost = matches!(
            o.kind,
            OutcomeKind::SquadLost { side: Side::Mine, .. } | OutcomeKind::VehicleLost { side: Side::Mine, .. } | OutcomeKind::FobLost { side: Side::Mine }
        );
        let enemy_fob_lost = matches!(o.kind, OutcomeKind::FobLost { side: Side::Enemy });
        let mut state = s.state.clone();
        state.outcomes.clear();
        state.marks = o.snapshot.marks.clone();
        state.marks.retain(|m| match m.kind {
            // where our unit was lost is where it stood: that says nothing about enemies being drawn to it
            MarkKind::Friendly => !(ours_lost && near(m.x, m.y, OWN_R)),
            // nor does an enemy FOB being where it was marked
            MarkKind::Fob | MarkKind::Hab => !(enemy_fob_lost && near(m.x, m.y, FOB_R)),
            _ => true,
        });
        let ground = g.speed_inf.iter().filter(|&&v| v > 0.0).count();
        let cells: Vec<usize> = (0..g.w * g.h)
            .filter(|&c| {
                let (cx, cy) = g.center(c);
                g.speed_inf[c] > 0.0 && near(cx, cy, PLACE_R.max(g.cell))
            })
            .collect();
        if cells.is_empty() {
            return None;
        }
        let even = cells.len() as f32 / ground as f32;
        Some(Case { input: ModelInput { state: Arc::new(state), ..base.clone() }, t: (o.t - LEAD).max(0.0), cells, even })
    }

    /// Log of how much of the enemy the model expected at the place, against an even spread over the
    /// map: 0 when it knew nothing, above 0 when it was right.
    fn score(&mut self, r: &Rules) -> f32 {
        self.input.rules = *r;
        let f = evaluate(&self.input, self.t);
        if f.total <= 0.0 {
            return 0.0;
        }
        let here: f32 = self.cells.iter().map(|&c| f.expected[c]).sum::<f32>() / f.total;
        ((1.0 - EVEN) * here / self.even + EVEN).ln()
    }
}

/// The outcome of one fit. `previous` is the start, kept so the update can be undone.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    pub rules: Rules,
    pub previous: Rules,
    /// Mean score of the logged places before and after (higher is better, 0 is an even spread).
    pub score_before: f32,
    pub score_after: f32,
}

/// The distance of each weight from its default, as a log ratio.
fn from_defaults(w: &[f32; Rules::LEN]) -> [f32; Rules::LEN] {
    let d = Rules::default().to_array();
    std::array::from_fn(|i| (w[i] / d[i]).ln())
}

fn total_score(cases: &mut [Case], r: &Rules) -> f32 {
    cases.iter_mut().map(|c| c.score(r)).sum()
}

fn fit(start: &Rules, cases: &mut [Case]) -> Fit {
    let start = start.limited();
    let n = cases.len().max(1) as f32;
    let base = start.to_array();
    let u = from_defaults(&base);
    let before = total_score(cases, &start);
    let moved = |step: &[f32; Rules::LEN]| Rules::from_array(&std::array::from_fn(|i| base[i] * step[i].exp())).limited();
    // The scores are close to straight lines over a step this small, so each weight has its best
    // place where the slope of the scores meets the pull of the defaults.
    let mut step = [0.0f32; Rules::LEN];
    for i in 0..Rules::LEN {
        const H: f32 = 0.05;
        let mut d = [0.0; Rules::LEN];
        d[i] = H;
        let up = total_score(cases, &moved(&d));
        d[i] = -H;
        let down = total_score(cases, &moved(&d));
        let slope = (up - down) / (2.0 * H);
        step[i] = (slope / (2.0 * PULL) - u[i]).clamp(-MAX_STEP, MAX_STEP);
    }
    // with the pull counted in, a step has to be worth it; try shorter ones before giving up
    let worth = |score: f32, r: &Rules| score - PULL * from_defaults(&r.to_array()).iter().map(|v| v * v).sum::<f32>();
    let had = worth(before, &start);
    for _ in 0..4 {
        let r = moved(&step);
        let after = total_score(cases, &r);
        if worth(after, &r) > had {
            return Fit { rules: r, previous: start, score_before: before / n, score_after: after / n };
        }
        step.iter_mut().for_each(|v| *v *= 0.5);
    }
    Fit { rules: start, previous: start, score_before: before / n, score_after: before / n }
}

/// A refit of one match: the layer weights (started from the layer's own, or the global ones when the
/// layer has none) and the global weights, each with the start kept for undo.
#[derive(Debug, Clone, PartialEq)]
pub struct Refit {
    pub layer: Fit,
    pub global: Fit,
    /// Outcomes behind the fit.
    pub outcomes: usize,
}

/// Refits the layer and global weights to the outcomes of one match. `base` is the match as the model
/// reads it (its marks and rules are replaced). None when nothing should change.
pub fn refit_session(s: &Session, base: &ModelInput, layer_start: &Rules, global_start: &Rules) -> Option<Refit> {
    let mut cases: Vec<Case> = new_outcomes(s)?.into_iter().filter_map(|o| Case::new(base, s, o)).collect();
    if cases.len() < MIN_OUTCOMES {
        return None;
    }
    let layer = fit(layer_start, &mut cases);
    let global = if layer_start == global_start { layer.clone() } else { fit(global_start, &mut cases) };
    Some(Refit { layer, global, outcomes: cases.len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::tests_support::test_input;
    use crate::session::{Clock, FriendlyKind, Mark, Origin, Snapshot};

    /// Small deterministic PRNG (xorshift) so the made-up matches are reproducible.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f32 / (1u64 << 53) as f32
        }
        /// A place on the 2 km test map.
        fn place(&mut self) -> (f32, f32) {
            (100.0 + self.next() * 1800.0, 100.0 + self.next() * 1800.0)
        }
    }

    fn session(origin: Origin) -> Session {
        let mut s = Session::new("m".into(), "Layer", "V", 1, [None, None], 0);
        s.origin = origin;
        s.clock = Clock { start_wall_ms: Some(1), offset: 0.0 };
        s
    }

    const OURS: OutcomeKind = OutcomeKind::SquadLost { side: Side::Mine, label: String::new() };
    const THEIRS: OutcomeKind = OutcomeKind::SquadLost { side: Side::Enemy, label: String::new() };

    fn log(s: &mut Session, kind: OutcomeKind, t: f32, at: (f32, f32), marks: Vec<Mark>) {
        let id = s.state.outcomes.len() as u64 + 1;
        let snapshot = Snapshot { marks, ..Default::default() };
        s.state.outcomes.push(Outcome { id, t, kind, logged_at: 0, snapshot, at: Some(at), units: vec![] });
    }

    fn hab(x: f32, y: f32) -> Mark {
        Mark::new(1, MarkKind::Hab, x, y, 100.0)
    }

    /// `n` enemy squads met right by a marked enemy HAB, away from the flag.
    fn at_the_hab(n: usize, origin: Origin) -> Session {
        let mut s = session(origin);
        for i in 0..n {
            log(&mut s, THEIRS, 900.0 + 20.0 * i as f32, (1250.0, 450.0), vec![hab(1200.0, 400.0)]);
        }
        s
    }

    /// Ten outcomes anywhere on the map, with an enemy HAB, rally and FOB marked anywhere else.
    fn unrelated(rng: &mut Rng, ours: bool) -> Session {
        let mut s = session(Origin::Match);
        let marks: Vec<Mark> = [MarkKind::Hab, MarkKind::Rally, MarkKind::Fob]
            .into_iter()
            .enumerate()
            .map(|(i, k)| {
                let (x, y) = rng.place();
                Mark::new(i as u64 + 1, k, x, y, 100.0)
            })
            .collect();
        for i in 0..10 {
            let at = rng.place();
            let mut m = marks.clone();
            if ours {
                let mut f = Mark::new(9, MarkKind::Friendly, at.0, at.1, 200.0);
                f.friendly = Some(FriendlyKind::Squad);
                m.push(f);
            }
            log(&mut s, if ours { OURS } else { THEIRS }, 900.0 + 60.0 * i as f32, at, m);
        }
        s
    }

    fn refit(s: &Session, r: &Rules) -> Refit {
        refit_session(s, &test_input(vec![]), r, r).expect("enough outcomes")
    }

    #[test]
    fn enemies_met_at_their_hab_make_a_hab_count_for_more() {
        let d = Rules::default();
        let r = refit(&at_the_hab(10, Origin::Match), &d);
        assert_eq!(r.outcomes, 10);
        assert!(r.global.rules.hab_spawn > 1.03 * d.hab_spawn, "{:?}", r.global.rules);
        assert!(r.global.score_after > r.global.score_before);
        assert_eq!((r.layer.previous, r.global.previous), (d, d), "the start is kept for undo");
    }

    #[test]
    fn outcomes_that_have_nothing_to_do_with_the_marks_leave_the_weights_about_where_they_were() {
        let d = Rules::default();
        for ours in [false, true] {
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
            let mut r = d;
            for _ in 0..12 {
                r = refit(&unrelated(&mut rng, ours), &r).global.rules;
            }
            for ((name, v), (_, def)) in r.as_pairs().into_iter().zip(d.as_pairs()) {
                assert!((v / def - 1.0).abs() < 0.2, "ours {ours}: {name} went from {def} to {v}");
            }
        }
    }

    #[test]
    fn no_number_of_matches_takes_a_weight_past_its_limits() {
        let s = at_the_hab(MAX_OUTCOMES, Origin::Match);
        let mut r = Rules::default();
        for _ in 0..15 {
            let next = refit(&s, &r).global.rules;
            let ((a, b), (lo, hi)) = ((r.to_array(), next.to_array()), Rules::limits());
            for i in 0..Rules::LEN {
                assert!((b[i] / a[i]).ln().abs() <= MAX_STEP + 1e-4, "weight {i} jumped from {} to {}", a[i], b[i]);
                assert!(b[i] >= lo.to_array()[i] && b[i] <= hi.to_array()[i], "weight {i} is {}", b[i]);
            }
            r = next;
        }
        assert!(r.hab_spawn > 4.5, "it still learned: {r:?}");
    }

    #[test]
    fn a_match_teaches_only_once() {
        let mut s = at_the_hab(10, Origin::Match);
        assert!(new_outcomes(&s).is_some());
        mark_learned(&mut s);
        // closed and opened again
        let mut s: Session = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(new_outcomes(&s).is_none());
        // a few more don't bring the old ones back; enough new ones count on their own
        for i in 0..MIN_OUTCOMES {
            assert!(new_outcomes(&s).is_none(), "{i} new");
            log(&mut s, THEIRS, 1500.0, (1250.0, 450.0), vec![]);
        }
        assert_eq!(new_outcomes(&s).map(|o| o.len()), Some(MIN_OUTCOMES));
    }

    #[test]
    fn our_own_mark_where_we_lost_it_is_no_evidence() {
        // the same losses with and without our squad marked on the spot score alike
        let d = Rules::default();
        let with_mark = unrelated(&mut Rng(5), true);
        let mut without = with_mark.clone();
        for o in &mut without.state.outcomes {
            o.snapshot.marks.retain(|m| m.kind != MarkKind::Friendly);
        }
        assert_eq!(refit(&with_mark, &d), refit(&without, &d));
    }

    #[test]
    fn a_destroyed_enemy_fob_does_not_vouch_for_its_own_mark() {
        let mut s = session(Origin::Match);
        for i in 0..10 {
            let fob = Mark::new(1, MarkKind::Fob, 600.0, 500.0, 100.0);
            log(&mut s, OutcomeKind::FobLost { side: Side::Enemy }, 900.0 + i as f32, (600.0, 500.0), vec![fob, hab(680.0, 500.0)]);
        }
        let r = refit(&s, &Rules::default()).global.rules;
        assert!(r.fob_spawn <= 1.0 && r.hab_spawn <= 4.0, "{r:?}");
    }

    /// The done-when of #172: on matches made up from known rules, the fitted weights predict outcomes
    /// they haven't seen better than the defaults do.
    #[test]
    fn fitted_weights_predict_unseen_outcomes_better_than_the_defaults() {
        let truth = Rules { hab_spawn: 14.0, objective: 0.5, ..Rules::default() };
        let mut rng = Rng(77);
        let mut matches: Vec<Session> = Vec::new();
        for _ in 0..16 {
            let mut s = session(Origin::Match);
            let (x, y) = rng.place();
            let mut inp = test_input(vec![hab(x, y)]);
            inp.rules = truth;
            for i in 0..10 {
                let t = 900.0 + 60.0 * i as f32;
                let f = evaluate(&inp, t - LEAD);
                let mut left = rng.next() * f.total;
                let c = f.expected.iter().position(|v| { left -= v; left <= 0.0 }).unwrap_or(0);
                log(&mut s, THEIRS, t, inp.grid.center(c), vec![hab(x, y)]);
            }
            matches.push(s);
        }
        let (train, unseen) = matches.split_at(8);
        let d = Rules::default();
        let mut r = d;
        for s in train {
            r = refit(s, &r).global.rules;
        }
        let base = test_input(vec![]);
        let mut cases: Vec<Case> = unseen.iter().flat_map(|s| s.state.outcomes.iter().filter_map(|o| Case::new(&base, s, o))).collect();
        let (fitted, defaults) = (total_score(&mut cases, &r), total_score(&mut cases, &d));
        assert!(fitted > defaults, "fitted {fitted} should beat the defaults {defaults}");
        assert!(r.hab_spawn > d.hab_spawn && r.objective < d.objective, "{r:?}");
    }

    #[test]
    fn too_few_outcomes_change_nothing() {
        let d = Rules::default();
        let s = at_the_hab(MIN_OUTCOMES - 1, Origin::Match);
        assert!(refit_session(&s, &test_input(vec![]), &d, &d).is_none());
        // one without a place, a match result and an enemy vehicle don't make up the number
        let mut s = at_the_hab(MIN_OUTCOMES, Origin::Match);
        assert!(new_outcomes(&s).is_some());
        let mut no_place = s.clone();
        no_place.state.outcomes[0].at = None;
        assert!(new_outcomes(&no_place).is_none());
        s.state.outcomes[0].kind = OutcomeKind::MatchResult { winner: Side::Mine, tickets_left: None };
        assert!(new_outcomes(&s).is_none());
        s.state.outcomes[0].kind = OutcomeKind::VehicleLost { side: Side::Enemy, vehicle: None, vclass: None };
        assert!(new_outcomes(&s).is_none());
    }

    #[test]
    fn scenario_runs_and_unstarted_plans_never_count() {
        assert!(new_outcomes(&at_the_hab(20, Origin::Scenario)).is_none());
        let mut unstarted = at_the_hab(20, Origin::Planning);
        unstarted.clock = Clock::default();
        assert!(new_outcomes(&unstarted).is_none());
        // a Planning Tool match whose clock was started does count
        assert!(new_outcomes(&at_the_hab(20, Origin::Planning)).is_some());
    }

    #[test]
    fn a_place_off_the_map_is_skipped() {
        let mut s = at_the_hab(MIN_OUTCOMES, Origin::Match);
        s.state.outcomes[0].at = Some((9000.0, 9000.0));
        let d = Rules::default();
        assert!(refit_session(&s, &test_input(vec![]), &d, &d).is_none());
    }
}
