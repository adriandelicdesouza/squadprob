//! Frame cache for smooth scrubbing (spec §6.5, §12).
//!
//! The field is computed at fixed time steps on background threads, nearest to the scrub cursor and
//! to "now" first. Scrubbing only blends the two cached frames around the cursor and never waits for
//! a recompute. An edit invalidates only the frames at or after the earliest time it touches.

use crate::field::{evaluate, ModelInput};
use parking_lot::{Condvar, Mutex};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Seconds between cached frames.
pub const STEP: f32 = 10.0;
/// Frames kept around the scrub cursor (each side).
const FOCUS_SPAN: i64 = 60;
/// Frames kept behind "now".
const NOW_BACK: i64 = 12;
const CAP: usize = 420;

/// A cached field, quantized to u16 per cell to keep hundreds of frames in memory.
pub struct Frame {
    pub idx: i64,
    pub t: f32,
    pub w: usize,
    pub h: usize,
    exp_scale: f32,
    exp: Vec<u16>,
    veh_scale: f32,
    veh: Vec<u16>,
    pub total: f32,
    pub vehicles_total: f32,
    /// Milliseconds spent computing it.
    pub cost_ms: f32,
}

fn quantize(v: &[f32]) -> (f32, Vec<u16>) {
    let mx = v.iter().copied().fold(0.0f32, f32::max);
    if mx <= 0.0 {
        return (0.0, vec![0; v.len()]);
    }
    let s = mx / 65535.0;
    (s, v.iter().map(|x| ((x / s).round()).clamp(0.0, 65535.0) as u16).collect())
}

impl Frame {
    pub fn expected_at(&self, c: usize) -> f32 {
        self.exp[c] as f32 * self.exp_scale
    }
    pub fn vehicles_at(&self, c: usize) -> f32 {
        self.veh[c] as f32 * self.veh_scale
    }
}

/// Blend two frames (alpha 0 = a, 1 = b) into f32 buffers.
pub fn blend_into(a: &Frame, b: &Frame, alpha: f32, exp: &mut Vec<f32>, veh: &mut Vec<f32>) {
    let n = a.w * a.h;
    exp.resize(n, 0.0);
    veh.resize(n, 0.0);
    let (ia, ib) = (1.0 - alpha, alpha);
    let (sa, sb) = (a.exp_scale * ia, b.exp_scale * ib);
    let (va, vb) = (a.veh_scale * ia, b.veh_scale * ib);
    for c in 0..n {
        exp[c] = a.exp[c] as f32 * sa + b.exp[c] as f32 * sb;
        veh[c] = a.veh[c] as f32 * va + b.veh[c] as f32 * vb;
    }
}

struct State {
    input: Option<Arc<ModelInput>>,
    gen: u64,
    /// (generation, earliest time it changed)
    changes: Vec<(u64, f32)>,
    frames: BTreeMap<i64, Arc<Frame>>,
    inflight: HashSet<i64>,
    focus: f32,
    now: f32,
    end: f32,
    stop: bool,
}

struct Shared {
    st: Mutex<State>,
    cv: Condvar,
    version: AtomicU64,
}

pub struct FrameCache {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

fn idx_of(t: f32) -> i64 {
    (t / STEP).floor() as i64
}

impl State {
    fn wanted(&self) -> Vec<i64> {
        let end = idx_of(self.end.max(0.0)) + 1;
        let f = idx_of(self.focus.max(0.0)).min(end);
        let nw = idx_of(self.now.max(0.0)).min(end);
        let mut v: Vec<i64> = ((f - FOCUS_SPAN).max(0)..=(f + FOCUS_SPAN).min(end))
            .chain((nw - NOW_BACK).max(0)..=(nw + 61).min(end))
            .collect();
        // cursor and now first, then outward from both
        v.sort_by_key(|&c| ((c - f).abs().min((c - nw).abs()), c));
        v.dedup();
        v
    }

    fn pick(&self) -> Option<i64> {
        self.input.as_ref()?;
        self.wanted().into_iter().find(|i| !self.frames.contains_key(i) && !self.inflight.contains(i))
    }

    fn evict(&mut self) {
        if self.frames.len() <= CAP {
            return;
        }
        let keep: HashSet<i64> = self.wanted().into_iter().collect();
        let f = idx_of(self.focus);
        let mut cands: Vec<i64> = self.frames.keys().copied().filter(|k| !keep.contains(k)).collect();
        cands.sort_by_key(|k| -(k - f).abs());
        for k in cands {
            if self.frames.len() <= CAP {
                break;
            }
            self.frames.remove(&k);
        }
    }
}

impl FrameCache {
    pub fn new(threads: usize) -> Self {
        let shared = Arc::new(Shared {
            st: Mutex::new(State {
                input: None,
                gen: 0,
                changes: Vec::new(),
                frames: BTreeMap::new(),
                inflight: HashSet::new(),
                focus: 0.0,
                now: 0.0,
                end: 0.0,
                stop: false,
            }),
            cv: Condvar::new(),
            version: AtomicU64::new(0),
        });
        let workers = (0..threads.max(1))
            .map(|i| {
                let sh = shared.clone();
                std::thread::Builder::new()
                    .name(format!("field-{i}"))
                    .spawn(move || worker(sh))
                    .expect("spawn field worker")
            })
            .collect();
        FrameCache { shared, workers }
    }

    /// Replace the model input. `dirty_from`: earliest match time affected, or None for everything.
    pub fn set_input(&self, input: Arc<ModelInput>, dirty_from: Option<f32>) {
        let mut st = self.shared.st.lock();
        st.gen += 1;
        let from = dirty_from.unwrap_or(f32::NEG_INFINITY);
        let g = st.gen;
        st.changes.push((g, from));
        if st.changes.len() > 256 {
            st.changes.drain(0..128);
        }
        st.frames.retain(|_, f| f.t < from);
        st.input = Some(input);
        drop(st);
        self.shared.version.fetch_add(1, Ordering::Relaxed);
        self.shared.cv.notify_all();
    }

    /// Tell the workers where to look: the scrub cursor, the current match time and the timeline end.
    pub fn set_focus(&self, focus: f32, now: f32, end: f32) {
        let mut st = self.shared.st.lock();
        let changed = idx_of(st.focus) != idx_of(focus) || idx_of(st.now) != idx_of(now) || idx_of(st.end) != idx_of(end);
        st.focus = focus;
        st.now = now;
        st.end = end;
        drop(st);
        if changed {
            self.shared.cv.notify_all();
        }
    }

    /// Bumped whenever frames are added or dropped.
    pub fn version(&self) -> u64 {
        self.shared.version.load(Ordering::Relaxed)
    }

    /// The two frames around `t` and the blend factor, using the nearest available frames when the
    /// exact ones aren't ready yet. None only when nothing is cached.
    pub fn sample(&self, t: f32) -> Option<(Arc<Frame>, Arc<Frame>, f32)> {
        let st = self.shared.st.lock();
        let i = idx_of(t.max(0.0));
        let a = st.frames.get(&i).cloned();
        let b = st.frames.get(&(i + 1)).cloned();
        match (a, b) {
            (Some(a), Some(b)) => {
                let al = ((t - a.t) / STEP).clamp(0.0, 1.0);
                Some((a, b, al))
            }
            (Some(a), None) => Some((a.clone(), a, 0.0)),
            (None, Some(b)) => Some((b.clone(), b, 0.0)),
            (None, None) => {
                let below = st.frames.range(..i).next_back().map(|(_, f)| f.clone());
                let above = st.frames.range(i..).next().map(|(_, f)| f.clone());
                let near = match (below, above) {
                    (Some(x), Some(y)) => {
                        if (t - x.t).abs() <= (y.t - t).abs() {
                            x
                        } else {
                            y
                        }
                    }
                    (Some(x), None) => x,
                    (None, Some(y)) => y,
                    _ => return None,
                };
                Some((near.clone(), near, 0.0))
            }
        }
    }

    /// (ready, wanted) frame counts, for a progress hint.
    pub fn progress(&self) -> (usize, usize) {
        let st = self.shared.st.lock();
        let w = st.wanted();
        let ready = w.iter().filter(|i| st.frames.contains_key(i)).count();
        (ready, w.len())
    }

    /// Cached frame indices, for drawing which part of the timeline is ready.
    pub fn ready_indices(&self) -> Vec<i64> {
        self.shared.st.lock().frames.keys().copied().collect()
    }

    /// Block until the frame containing t is ready (tests and tools only; the UI never waits).
    pub fn wait_for(&self, t: f32, timeout: std::time::Duration) -> bool {
        let start = std::time::Instant::now();
        loop {
            {
                let st = self.shared.st.lock();
                if st.frames.contains_key(&idx_of(t)) {
                    return true;
                }
            }
            if start.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

impl Drop for FrameCache {
    fn drop(&mut self) {
        self.shared.st.lock().stop = true;
        self.shared.cv.notify_all();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

fn worker(sh: Arc<Shared>) {
    loop {
        let (idx, input, gen) = {
            let mut st = sh.st.lock();
            loop {
                if st.stop {
                    return;
                }
                if let Some(i) = st.pick() {
                    st.inflight.insert(i);
                    break (i, st.input.clone().unwrap(), st.gen);
                }
                sh.cv.wait(&mut st);
            }
        };
        let t = idx as f32 * STEP;
        let t0 = std::time::Instant::now();
        let f = evaluate(&input, t);
        let cost_ms = t0.elapsed().as_secs_f32() * 1000.0;
        let (exp_scale, exp) = quantize(&f.expected);
        let (veh_scale, veh) = quantize(&f.vehicles);
        let vehicles_total = f.vehicles.iter().sum();
        let frame = Arc::new(Frame { idx, t, w: f.w, h: f.h, exp_scale, exp, veh_scale, veh, total: f.total, vehicles_total, cost_ms });
        let mut st = sh.st.lock();
        st.inflight.remove(&idx);
        // valid unless a later change touched this time
        let stale = st.changes.iter().any(|&(g, from)| g > gen && t >= from);
        if !stale {
            st.frames.insert(idx, frame);
            st.evict();
            drop(st);
            sh.version.fetch_add(1, Ordering::Relaxed);
        } else {
            drop(st);
            sh.cv.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::tests_support::test_input;
    use crate::session::{EditState, Mark, MarkKind};
    use std::time::Duration;

    #[test]
    fn computes_frames_near_focus_and_invalidates_after_edit() {
        let cache = FrameCache::new(2);
        let inp = Arc::new(test_input(vec![]));
        cache.set_input(inp.clone(), None);
        cache.set_focus(100.0, 100.0, 400.0);
        assert!(cache.wait_for(100.0, Duration::from_secs(20)));
        assert!(cache.wait_for(50.0, Duration::from_secs(20)));
        let (a, _b, _) = cache.sample(105.0).unwrap();
        assert_eq!(a.idx, 10);
        let old_total = a.total;

        // an edit at t=80 keeps frames before 80 and drops the rest
        let mut st = EditState::default();
        let mut m = Mark::new(1, MarkKind::Seen, 500.0, 500.0, 80.0);
        m.count = 10;
        st.marks.push(m);
        let mut inp2 = (*inp).clone();
        inp2.state = Arc::new(st);
        // Workers may recompute and insert frames at t >= 80 at any moment after set_input, so the
        // check is that frames before the edit survive it, not that no frame at or after 80 exists.
        let kept_before: Vec<i64> = {
            let s = cache.shared.st.lock();
            s.frames.keys().copied().filter(|&k| (k as f32) * STEP < 80.0).collect()
        };
        assert!(!kept_before.is_empty(), "frames before the edit should exist before it");
        cache.set_input(Arc::new(inp2), Some(80.0));
        {
            let s = cache.shared.st.lock();
            for k in &kept_before {
                assert!(s.frames.contains_key(k), "frame {k} before the edit was dropped");
            }
        }
        assert!(cache.wait_for(100.0, Duration::from_secs(20)));
        let (a, _, _) = cache.sample(100.0).unwrap();
        assert_eq!(a.idx, 10);
        // total is still the enemy count (the mark is part of it), but the frame was recomputed
        assert!((a.total - old_total).abs() < 2.0);
        let near = a.expected_at(crate::grid::Grid::cell_of(&inp.grid, 500.0, 500.0));
        assert!(near > 0.05, "mark should show in recomputed frame, got {near}");
    }

    #[test]
    fn blend_interpolates() {
        let mk = |v: f32| Frame {
            idx: 0,
            t: 0.0,
            w: 1,
            h: 1,
            exp_scale: v / 65535.0,
            exp: vec![65535],
            veh_scale: 0.0,
            veh: vec![0],
            total: v,
            vehicles_total: 0.0,
            cost_ms: 0.0,
        };
        let (a, b) = (mk(2.0), mk(4.0));
        let (mut e, mut v) = (Vec::new(), Vec::new());
        blend_into(&a, &b, 0.25, &mut e, &mut v);
        assert!((e[0] - 2.5).abs() < 1e-3);
    }
}
