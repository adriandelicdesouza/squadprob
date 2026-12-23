//! What the 2D map reads on every frame (#341): the flag states, zones and lane situation at the viewed
//! time, and the past-FOB weights. Working these out walks the match's flag events, the lane fit and
//! the FOB model, so they are kept until the match, the viewed time or the team changes. A pan or a hover
//! no longer redoes them.

use super::*;
use squadprob_core::flags::{self, Situation, Zone};
use squadprob_core::fobmodel::Context;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Flag state at one viewed time, for one team.
pub(super) struct FlagFrame {
    pub flags: BTreeMap<String, FlagState>,
    pub zones: Vec<Zone>,
    pub sit: Situation,
    /// The capture-sequence set of each slot (from `flags::flag_sets`), depends on the layer only.
    pub set_of: Vec<Option<usize>>,
}

/// Session revision, viewed time (bits) and my team: what the flag state depends on.
type FlagKey = (u64, u32, u8);
/// Session revision, viewed time (bits), team, and the address of the FOB model in use.
type PastKey = (u64, u32, u8, usize);

#[derive(Default)]
pub(super) struct FrameCache {
    flags: RefCell<Option<(FlagKey, Arc<FlagFrame>)>>,
    past: RefCell<Option<(PastKey, Arc<Vec<(f32, f32, f32)>>)>>,
}

impl Live {
    /// The flag state at the viewed time, worked out again only when the match, the time or the team changed.
    pub(super) fn flag_frame(&self) -> Arc<FlagFrame> {
        let key = (self.session.revision, self.view_t.to_bits(), self.session.my_team);
        if let Some((k, f)) = &*self.frame_cache.flags.borrow() {
            if *k == key {
                return f.clone();
            }
        }
        let layer = &self.data.layer;
        let team = self.session.my_team;
        let flags = flags::flags_at(layer, &self.session.state, self.view_t);
        let zones = flags::zones(layer, &flags, team);
        let sit = flags::situation(layer, &flags, team, 1.0, 0.4);
        let set_of = flags::flag_sets(layer);
        let f = Arc::new(FlagFrame { flags, zones, sit, set_of });
        *self.frame_cache.flags.borrow_mut() = Some((key, f.clone()));
        f
    }

    /// The past-FOB weights the FOB layer draws for `team` at the viewed time, kept until something they depend on changes.
    pub(super) fn past_fob_weights(&self, team: u8) -> Arc<Vec<(f32, f32, f32)>> {
        let Some(model) = self.intel.fob_model.as_ref() else { return Arc::new(Vec::new()) };
        let key = (self.session.revision, self.view_t.to_bits(), team, Arc::as_ptr(model) as usize);
        if let Some((k, v)) = &*self.frame_cache.past.borrow() {
            if *k == key {
                return v.clone();
            }
        }
        let faction = self.session.unit_of(team).and_then(|u| self.units.get(u)).and_then(|u| u.faction.clone());
        let ctx: Context = Context::at(&self.data.layer, &self.session.state, self.session.my_team, team, faction, self.view_t);
        let v = Arc::new(model.weighted(&ctx));
        *self.frame_cache.past.borrow_mut() = Some((key, v.clone()));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::super::testlive;
    use super::*;

    #[test]
    fn the_flag_state_is_kept_while_nothing_it_depends_on_changes() {
        let (mut l, _) = testlive::live();
        let first = l.flag_frame();
        // a pan or a hover asks again at the same time: the same frame comes back, nothing is worked out twice
        assert!(Arc::ptr_eq(&first, &l.flag_frame()));
        // the frame matches a fresh working-out of the same flags
        let direct = flags::flags_at(&l.data.layer, &l.session.state, l.view_t);
        assert_eq!(first.flags, direct);
        // a new viewed time is worked out again
        l.view_t += 1.0;
        assert!(!Arc::ptr_eq(&first, &l.flag_frame()));
    }
}
