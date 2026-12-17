//! Horizontal distances are positive from the start, opposite GPUI's content offset.
const CELL: f32 = 50. + 10.;

pub fn edges(offset: f32, max: f32) -> [bool; 2] {
    [offset > 0.5, offset < max - 0.5]
}

pub fn page(offset: f32, max: f32, right: bool) -> f32 {
    (offset + if right { 3. * CELL } else { -3. * CELL }).clamp(0., max)
}

#[derive(Clone, Copy)]
pub struct Drag {
    start: f32,
    offset: f32,
    pub dragging: bool,
}

impl Drag {
    pub fn new(start: f32, offset: f32) -> Self {
        Self {
            start,
            offset,
            dragging: false,
        }
    }

    pub fn is_drag(&self, x: f32) -> bool {
        self.dragging || (x - self.start).abs() > 4.
    }

    pub fn moved(&mut self, x: f32, max: f32) -> Option<f32> {
        self.dragging = self.is_drag(x);
        self.dragging
            .then(|| (self.offset - (x - self.start)).clamp(0., max))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_past_four_pixels_and_stays_a_drag() {
        for sign in [-1., 1.] {
            let mut drag = Drag::new(20., 50.);
            assert_eq!(drag.moved(20. + sign * 3., 100.), None);
            assert_eq!(drag.moved(20. + sign * 4., 100.), None);
            assert_eq!(drag.moved(20. + sign * 5., 100.), Some(50. - sign * 5.));
            assert_eq!(drag.moved(20., 100.), Some(50.));
            assert_eq!(drag.moved(-100., 100.), Some(100.));
            assert_eq!(drag.moved(100., 100.), Some(0.));
        }
    }

    #[test]
    fn pages_three_cells_and_only_shows_reachable_sides() {
        assert_eq!(page(10., 400., true), 190.);
        assert_eq!(page(190., 400., false), 10.);
        assert_eq!(page(10., 100., false), 0.);
        assert_eq!(page(90., 100., true), 100.);
        assert_eq!(edges(0., 0.), [false, false]);
        assert_eq!(edges(0., 100.), [false, true]);
        assert_eq!(edges(50., 100.), [true, true]);
        assert_eq!(edges(100., 100.), [true, false]);
    }
}
