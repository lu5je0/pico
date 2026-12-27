//! Project terminal cells onto the local or shared viewport.
/// Split unused space between the two edges instead of accumulating it at
/// the right/bottom. Quantize only the origin, in physical display pixels.
pub(super) fn centered_origin(start: f32, available: f32, used: f32, scale: f32) -> f32 {
    let unused = (available - used).max(0.);
    ((start + unused / 2.) * scale).round() / scale
}

pub(super) fn mouse_coord(offset: f32, cell: f32, count: u16, units: u16) -> u32 {
    let max = count as u32 * units as u32;
    ((offset * units as f32 / cell).floor() as u32).min(max.saturating_sub(1)) + 1
}
pub(super) fn preview_scale(
    (cols, rows): (u16, u16),
    (cw, ch): (f32, f32),
    (width, height): (f32, f32),
) -> f32 {
    (width / (cols as f32 * cw))
        .min(height / (rows as f32 * ch))
        .clamp(0.001, 1.)
}
#[cfg(test)]
mod viewport_tests {
    #[test]
    fn centers_each_split_independently() {
        let scale = 5. / 3.;
        // 84 complete 17px columns, five spare pixels at either edge.
        for start in [102., 1542.] {
            let x = super::centered_origin(start / scale, 1438. / scale, 1428. / scale, scale);
            assert_eq!((x * scale).round(), start + 5.);
        }
        assert_eq!(super::centered_origin(3., 100., 100., 1.), 3.);
        assert_eq!(super::centered_origin(7., 55., 44., 1.), 13.);
        assert_eq!(super::centered_origin(7., 5., 22., 1.), 7.);
    }
    #[test]
    fn pointer_coordinates_cover_physical_sgr_and_cell_modes() {
        assert_eq!(super::mouse_coord(0., 10., 100, 17), 1);
        assert_eq!(super::mouse_coord(146., 10., 100, 17), 249);
        assert_eq!(super::mouse_coord(146., 10., 100, 1), 15);
        assert_eq!(super::mouse_coord(2000., 10., 100, 17), 1700);
        assert_eq!(super::mouse_coord(-1., 10., 100, 1), 1);
    }
    #[test]
    fn fit_entire_viewport_without_enlarging() {
        assert_eq!(
            super::preview_scale((120, 40), (10., 22.), (600., 1200.)),
            0.5
        );
        assert_eq!(
            super::preview_scale((64, 80), (10., 22.), (1600., 880.)),
            0.5
        );
        assert_eq!(
            super::preview_scale((64, 30), (10., 22.), (1600., 880.)),
            1.
        );
    }
}
