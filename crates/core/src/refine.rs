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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn empty_outcomes_change_nothing() {
        let start = Rules::default();
        let f = fit(&start, &[], FitOpts::default());
        assert_eq!(f.rules, start);
        assert_eq!(f.loss_after, 0.0);
    }
}
