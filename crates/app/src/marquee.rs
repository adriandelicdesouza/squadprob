//! Marquee (box) selection on the 2D map (#224): the geometry behind a Shift+drag on empty ground.
//! Pure screen-space logic so it can be tested without a window.

use egui::{Pos2, Rect};
use squadprob_core::session::MarkId;

/// A drag shorter than this (screen points) is a click, not a box.
pub const MIN_BOX_PX: f32 = 4.0;

/// The box spanned by two corners, whichever way round they were dragged.
pub fn box_from(a: Pos2, b: Pos2) -> Rect {
    Rect::from_min_max(Pos2::new(a.x.min(b.x), a.y.min(b.y)), Pos2::new(a.x.max(b.x), a.y.max(b.y)))
}

/// Whether a drag from `a` to `b` is long enough to count as a box.
pub fn is_box(a: Pos2, b: Pos2) -> bool {
    (b - a).length() >= MIN_BOX_PX
}

/// The ids of the marks whose screen position lies inside `rect` (edges included), in input order.
pub fn marks_in_box(rect: Rect, marks: impl IntoIterator<Item = (MarkId, Pos2)>) -> Vec<MarkId> {
    marks.into_iter().filter(|(_, p)| rect.contains(*p)).map(|(id, _)| id).collect()
}

/// Add `hits` to `selection`, keeping its order and skipping ids already in it.
pub fn extend_unique(selection: &mut Vec<MarkId>, hits: &[MarkId]) {
    for id in hits {
        if !selection.contains(id) {
            selection.push(*id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f32, y: f32) -> Pos2 {
        Pos2::new(x, y)
    }

    #[test]
    fn box_is_normalised_whichever_way_it_was_dragged() {
        let a = box_from(p(10.0, 20.0), p(30.0, 5.0));
        let b = box_from(p(30.0, 5.0), p(10.0, 20.0));
        assert_eq!(a, b);
        assert_eq!(a.min, p(10.0, 5.0));
        assert_eq!(a.max, p(30.0, 20.0));
    }

    #[test]
    fn short_drags_are_clicks_not_boxes() {
        assert!(!is_box(p(0.0, 0.0), p(1.0, 1.0)));
        assert!(!is_box(p(0.0, 0.0), p(0.0, 0.0)));
        assert!(is_box(p(0.0, 0.0), p(10.0, 0.0)));
        assert!(is_box(p(0.0, 0.0), p(3.0, 3.0))); // ~4.24 px diagonal
    }

    #[test]
    fn only_marks_inside_the_box_are_selected() {
        let rect = box_from(p(0.0, 0.0), p(100.0, 100.0));
        let marks = vec![(1, p(50.0, 50.0)), (2, p(150.0, 50.0)), (3, p(0.0, 100.0)), (4, p(-1.0, 50.0)), (5, p(99.0, 1.0))];
        assert_eq!(marks_in_box(rect, marks), vec![1, 3, 5]);
    }

    #[test]
    fn empty_box_or_no_marks_selects_nothing() {
        let rect = box_from(p(0.0, 0.0), p(10.0, 10.0));
        assert!(marks_in_box(rect, Vec::new()).is_empty());
        assert!(marks_in_box(rect, vec![(7, p(500.0, 500.0))]).is_empty());
    }

    #[test]
    fn extend_keeps_order_and_skips_duplicates() {
        let mut sel = vec![4, 2];
        extend_unique(&mut sel, &[2, 9, 4, 1]);
        assert_eq!(sel, vec![4, 2, 9, 1]);
    }
}
