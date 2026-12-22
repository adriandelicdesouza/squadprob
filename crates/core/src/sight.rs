//! What a squad can see from where it stands (#95), over the same 3D surface as the exposure tool:
//! terrain, and the buildings and trees when the map has them.

use crate::viewshed::{viewshed, Surface, ViewParams, Viewshed};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;

/// Closer than this a squad notices an enemy without a clear line: by ear, or round the corner.
pub const CLOSE_M: f32 = 20.0;
const EYE_M: f32 = 1.8;
const CACHE_CAP: usize = 512;

pub struct Sight {
    surface: Arc<Surface>,
    /// The surface has the buildings and trees, so cover doesn't need to shorten the range too.
    pub solid: bool,
    cache: Mutex<HashMap<(i32, i32, i32), Arc<Viewshed>>>,
}

impl Sight {
    pub fn new(surface: Arc<Surface>, solid: bool) -> Sight {
        Sight { surface, solid, cache: Mutex::default() }
    }

    /// The ground in sight of a standing soldier at (x, y), out to `range` metres. Cached.
    pub fn from(&self, x: f32, y: f32, range: f32) -> Arc<Viewshed> {
        let key = (x.round() as i32, y.round() as i32, range.round() as i32);
        if let Some(v) = self.cache.lock().get(&key) {
            return v.clone();
        }
        let p = ViewParams { eye_ref: EYE_M, eye_obs: EYE_M, range, cell: 4.0, step: self.surface.cell };
        let v = Arc::new(viewshed(&self.surface, (x, y), &p));
        let mut c = self.cache.lock();
        if c.len() >= CACHE_CAP {
            c.clear();
        }
        c.insert(key, v.clone());
        v
    }
}
