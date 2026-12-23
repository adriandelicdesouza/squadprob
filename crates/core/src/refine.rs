//! Refining rule weights from logged outcomes (#172).
//!
//! A logged outcome is replayed as a labelled observation: the features of each rule at the place
//! and time it happened, and whether the enemy was really there. The weights are nudged by bounded
//! coordinate steps toward the ones that predict those observations best (logistic log loss). Each
//! fit keeps the weights it started from, so a bad update can be undone, and the result is blended
//! into the global weights with `Rules::blend` by the same rule as the rest of the model.
//!
//! Pure computation, no I/O: the caller runs it off the UI thread.

use crate::rules::Rules;
use crate::session::{Mark, MarkKind, Session};

/// One replayed observation: `x` holds one feature per rule weight (in `Rules::to_array` order),
/// `y` is 1 when the enemy was there and 0 when not.
#[derive(Debug, Clone, PartialEq)]
pub struct Example {
    pub x: [f32; Rules::LEN],
    pub y: f32,
}

/// Bounds on a fit: how far one attempt may move a weight, and how far it may drift from its start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FitOpts {
    pub passes: usize,
    /// Largest move of one weight in one attempt.
    pub max_step: f32,
    /// Largest distance any weight may end up from where the fit started.
    pub max_drift: f32,
}

impl Default for FitOpts {
    fn default() -> Self {
        FitOpts { passes: 40, max_step: 0.25, max_drift: 2.0 }
    }
}

/// The outcome of one fit. `previous` is the start, kept so the update can be undone.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    pub rules: Rules,
    pub previous: Rules,
    pub loss_before: f32,
    pub loss_after: f32,
}

fn sigmoid(z: f32) -> f32 {
    1.0 / (1.0 + (-z).exp())
}

/// Mean logistic log loss of `w` over `examples` (lower is better). Empty input gives 0.
pub fn log_loss(w: &Rules, examples: &[Example]) -> f32 {
    if examples.is_empty() {
        return 0.0;
    }
    let w = w.to_array();
    let eps = 1e-6;
    let total: f32 = examples
        .iter()
        .map(|e| {
            let z: f32 = w.iter().zip(e.x.iter()).map(|(a, b)| a * b).sum();
            let p = sigmoid(z).clamp(eps, 1.0 - eps);
            -(e.y * p.ln() + (1.0 - e.y) * (1.0 - p).ln())
        })
        .sum();
    total / examples.len() as f32
}

/// Fits `start` to `examples` by bounded coordinate descent. A weight moves only when the move
/// lowers the loss; the step halves after a pass with no accepted move.
pub fn fit(start: &Rules, examples: &[Example], opts: FitOpts) -> Fit {
    let base = start.to_array();
    let mut w = base;
    let loss_before = log_loss(start, examples);
    let mut best = loss_before;
    let mut step = opts.max_step;
    for _ in 0..opts.passes {
        let mut moved = false;
        for i in 0..Rules::LEN {
            for d in [step, -step] {
                let mut cand = w;
                cand[i] = (w[i] + d).clamp(base[i] - opts.max_drift, base[i] + opts.max_drift);
                if cand[i] == w[i] {
                    continue;
                }
                let l = log_loss(&Rules::from_array(&cand), examples);
                if l < best {
                    best = l;
                    w = cand;
                    moved = true;
                    break;
                }
            }
        }
        if !moved {
            step *= 0.5;
            if step < 1e-4 {
                break;
            }
        }
    }
    Fit { rules: Rules::from_array(&w), previous: *start, loss_before, loss_after: best }
}

/// Usable outcomes (with a place) a match needs before its weights are refitted (#342). Below this
/// nothing changes: a handful of entries is too few to move the weights without noise.
pub const MIN_OUTCOMES: usize = 8;

/// Distance (m) of the control point each outcome gets: a place 1.5 km away where nothing was logged.
const CONTROL_OFFSET: f32 = 1500.0;

/// Saturating count: 0 for none, approaching 1 as the evidence piles up.
fn saturate(v: f32) -> f32 {
    v / (1.0 + v)
}

/// The rule evidence at `at` at match time `t`, read from the marks the snapshot held then (#342).
/// A feature is non-zero only where the marks can speak to a rule: enemy spawns (HAB, rally, FOB),
/// enemy contacts moving toward the place (heading), and our own units nearby (engage friendly).
/// The other rules get 0, so their weights stay where they are.
pub fn features_at(marks: &[Mark], at: (f32, f32), t: f32) -> [f32; Rules::LEN] {
    const NEAR: f32 = 800.0;
    let (mut hab, mut rally, mut fob, mut friendly) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    // heading: sum of w * cos(angle between the contact's heading and the direction to `at`), and sum of w
    let (mut hd_cos, mut hd_w) = (0.0f32, 0.0f32);
    for m in marks {
        if m.t > t || m.end.is_some_and(|e| e <= t) {
            continue;
        }
        let (dx, dy) = (at.0 - m.x, at.1 - m.y);
        let d = dx.hypot(dy);
        if m.friendly.is_some() {
            if d <= NEAR {
                friendly += (-d / 400.0).exp();
            }
            continue;
        }
        match m.kind {
            MarkKind::Hab => hab += (-d / 1000.0).exp(),
            MarkKind::Rally => rally += (-d / 1000.0).exp(),
            MarkKind::Fob => fob += (-d / 1000.0).exp(),
            _ => {
                let moving = m.speed.unwrap_or(0.0) > 0.0;
                if let (true, Some(hd), true) = (m.kind.is_contact(), m.heading, moving) {
                    if d > 0.0 && d <= NEAR {
                        let w = (-d / 400.0).exp();
                        hd_cos += w * (hd.cos() * dx + hd.sin() * dy) / d;
                        hd_w += w;
                    }
                }
            }
        }
    }
    let mut x = [0.0; Rules::LEN];
    x[3] = if hd_w > 0.0 { hd_cos / hd_w } else { 0.0 }; // heading
    x[5] = saturate(hab); // hab_spawn
    x[6] = saturate(rally); // rally_spawn
    x[7] = saturate(fob); // fob_spawn
    x[12] = saturate(friendly); // engage_friendly
    x
}

/// The replayed examples of a match: each usable outcome gives a positive example at its place and
/// a negative one at its control point, both read from the snapshot taken when it was logged.
/// None unless the match was played (not a scenario run, not an unstarted Planning Tool match, #251)
/// and has at least `MIN_OUTCOMES` outcomes with a place.
pub fn examples_from_session(s: &Session) -> Option<Vec<Example>> {
    if !s.is_real() {
        return None;
    }
    let mut out = Vec::new();
    for o in &s.state.outcomes {
        let Some(at) = o.at else { continue };
        let marks = &o.snapshot.marks;
        out.push(Example { x: features_at(marks, at, o.t), y: 1.0 });
        out.push(Example { x: features_at(marks, (at.0 + CONTROL_OFFSET, at.1), o.t), y: 0.0 });
    }
    (out.len() / 2 >= MIN_OUTCOMES).then_some(out)
}

/// A refit of one match: the layer weights (started from the layer's own, or the global ones when the
/// layer has none) and the global weights, each with the start kept for undo.
#[derive(Debug, Clone, PartialEq)]
pub struct Refit {
    pub layer: Fit,
    pub global: Fit,
    /// Usable outcomes behind the fit.
    pub outcomes: usize,
}

/// Refits the layer and global weights to the outcomes of one match. None when nothing should change.
pub fn refit_session(s: &Session, layer_start: &Rules, global_start: &Rules) -> Option<Refit> {
    let examples = examples_from_session(s)?;
    Some(Refit {
        layer: fit(layer_start, &examples, FitOpts::default()),
        global: fit(global_start, &examples, FitOpts::default()),
        outcomes: examples.len() / 2,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Clock, Mark, Origin, Outcome, OutcomeKind, Session, Side, Snapshot};

    /// An enemy group heading east along a line, `n` outcomes logged at the points it reaches.
    fn match_with_outcomes(n: usize, origin: Origin) -> Session {
        let mut s = Session::new("m".into(), "Layer", "V", 1, [None, None], 0);
        s.origin = origin;
        s.clock = Clock { start_wall_ms: Some(1), offset: 0.0, ..Default::default() };
        for i in 0..n {
            let t = 100.0 + i as f32 * 10.0;
            let at = (1000.0 + i as f32 * 50.0, 0.0);
            // a moving contact 400 m west of the place, heading east (0 rad) at 1.5 m/s
            let mut contact = Mark::new(1, MarkKind::Seen, at.0 - 400.0, at.1, t - 5.0);
            contact.heading = Some(0.0);
            contact.speed = Some(1.5);
            let snapshot = Snapshot { marks: vec![contact], ..Default::default() };
            s.state.outcomes.push(Outcome {
                id: i as u64 + 1,
                t,
                kind: OutcomeKind::SquadLost { side: Side::Mine, label: String::new() },
                logged_at: 0,
                snapshot,
                at: Some(at),
                units: vec![],
            });
        }
        s
    }

    /// Small deterministic PRNG (xorshift) so the synthetic matches are reproducible.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f32 / (1u64 << 53) as f32
        }
        fn feature(&mut self) -> f32 {
            self.next() * 2.0 - 1.0
        }
    }

    /// Simulated matches: each observation's features are random and its outcome is drawn from the
    /// generating rules. Returns one Vec<Example> per match.
    fn simulate(truth: &Rules, matches: usize, per_match: usize, seed: u64) -> Vec<Vec<Example>> {
        let mut rng = Rng(seed);
        let t = truth.to_array();
        (0..matches)
            .map(|_| {
                (0..per_match)
                    .map(|_| {
                        let mut x = [0.0; Rules::LEN];
                        for v in x.iter_mut() {
                            *v = rng.feature();
                        }
                        let z: f32 = t.iter().zip(x.iter()).map(|(a, b)| a * b).sum();
                        let y = if rng.next() < sigmoid(z) { 1.0 } else { 0.0 };
                        Example { x, y }
                    })
                    .collect()
            })
            .collect()
    }

    fn flatten(ms: &[Vec<Example>]) -> Vec<Example> {
        ms.iter().flatten().cloned().collect()
    }

    #[test]
    fn fitted_weights_predict_held_out_outcomes_better_than_defaults() {
        // Generating rules: the defaults with several weights moved well away from them.
        let mut truth = Rules::default();
        truth.objective += 1.5;
        truth.lane -= 0.5;
        truth.heading -= 1.0;
        truth.prefer_cover += 0.8;
        truth.avoid_open -= 0.6;

        let sims = simulate(&truth, 40, 30, 0x9E37_79B9_7F4A_7C15);
        let (train, test) = sims.split_at(28);
        let train = flatten(train);
        let test = flatten(test);

        let defaults = Rules::default();
        let fitted = fit(&defaults, &train, FitOpts::default());

        let held_default = log_loss(&defaults, &test);
        let held_fitted = log_loss(&fitted.rules, &test);
        assert!(
            held_fitted < held_default,
            "held-out loss: fitted {held_fitted} should beat defaults {held_default}"
        );
        assert!(fitted.loss_after < fitted.loss_before);
        // the fit learned the direction of the generating rules, not just noise
        assert!(fitted.rules.objective > defaults.objective);
        assert!(fitted.rules.heading < defaults.heading);
    }

    #[test]
    fn fit_is_bounded_and_keeps_the_previous_weights_for_undo() {
        let mut truth = Rules::default();
        truth.objective += 5.0;
        let train = flatten(&simulate(&truth, 20, 30, 7));
        let start = Rules::default();
        let opts = FitOpts { passes: 40, max_step: 0.25, max_drift: 0.5 };
        let f = fit(&start, &train, opts);

        assert_eq!(f.previous, start);
        let (a, b) = (f.rules.to_array(), start.to_array());
        for i in 0..Rules::LEN {
            assert!((a[i] - b[i]).abs() <= 0.5 + 1e-6, "weight {i} drifted past the bound");
        }
        // undo restores the start exactly
        assert_eq!(f.previous.to_array(), b);
    }

    #[test]
    fn logged_outcomes_change_the_weights() {
        // From the outcome log to new weights: enough outcomes with a place refit both the layer and
        // the global weights, and the heading weight moves toward the enemy moving at the places.
        let s = match_with_outcomes(10, Origin::Match);
        let defaults = Rules::default();
        let r = refit_session(&s, &defaults, &defaults).expect("10 outcomes are enough to refit");
        assert_eq!(r.outcomes, 10);
        assert!(r.global.loss_after < r.global.loss_before);
        assert!(r.global.rules.heading > defaults.heading, "heading weight should rise: {:?}", r.global.rules);
        assert_eq!(r.layer.previous, defaults, "the layer start is kept for undo");
        assert_eq!(r.global.previous, defaults, "the global start is kept for undo");
        assert_ne!(r.layer.rules, defaults);
    }

    #[test]
    fn below_the_minimum_nothing_changes() {
        let s = match_with_outcomes(MIN_OUTCOMES - 1, Origin::Match);
        assert!(examples_from_session(&s).is_none());
        assert!(refit_session(&s, &Rules::default(), &Rules::default()).is_none());
    }

    #[test]
    fn outcomes_without_a_place_do_not_count() {
        let mut s = match_with_outcomes(MIN_OUTCOMES, Origin::Match);
        for o in s.state.outcomes.iter_mut().skip(1) {
            o.at = None;
        }
        assert!(examples_from_session(&s).is_none());
    }

    #[test]
    fn scenario_runs_and_unstarted_plans_never_count() {
        assert!(refit_session(&match_with_outcomes(20, Origin::Scenario), &Rules::default(), &Rules::default()).is_none());
        let mut unstarted = match_with_outcomes(20, Origin::Planning);
        unstarted.clock = Clock::default();
        assert!(refit_session(&unstarted, &Rules::default(), &Rules::default()).is_none());
        // a Planning Tool match whose clock was started does count
        assert!(refit_session(&match_with_outcomes(20, Origin::Planning), &Rules::default(), &Rules::default()).is_some());
    }

    #[test]
    fn marks_after_the_outcome_or_already_ended_are_ignored() {
        let mut later = Mark::new(9, MarkKind::Seen, 0.0, 0.0, 500.0);
        later.heading = Some(0.0);
        later.speed = Some(1.0);
        assert_eq!(features_at(&[later.clone()], (100.0, 0.0), 100.0), [0.0; Rules::LEN]);
        let mut ended = later.clone();
        ended.t = 0.0;
        ended.end = Some(50.0);
        assert_eq!(features_at(&[ended], (100.0, 0.0), 100.0), [0.0; Rules::LEN]);
    }

    #[test]
    fn empty_outcomes_change_nothing() {
        let start = Rules::default();
        let f = fit(&start, &[], FitOpts::default());
        assert_eq!(f.rules, start);
        assert_eq!(f.loss_after, 0.0);
    }
}
