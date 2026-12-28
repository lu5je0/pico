//! Project terminal cells onto the local or shared viewport.
/// Split unused space between the two edges instead of accumulating it at
/// the right/bottom. Quantize only the origin, in physical display pixels.
pub(crate) fn cell_metrics(pt: f32, scale: f32) -> (f32, f32, f32) {
    cell_for(pt, scale, cfg!(target_os = "macos"))
}

// Use the same point widths as Kitty on macOS. Quantize at the output
// scale, not the font size (which changes with PTY preview zoom).
pub(super) fn cursor_stroke(points: f32, scale: f32) -> f32 {
    (points * scale).round().max(1.) / scale
}

fn cell_for(pt: f32, scale: f32, mac: bool) -> (f32, f32, f32) {
    // AppKit uses points directly, Linux uses 96 logical pixels per inch.
    let fs = if mac { pt } else { pt * 96. / 72. };
    let snap = |v: f32| {
        let physical = v * scale;
        (if mac {
            physical.ceil()
        } else {
            physical.round()
        })
        .max(1.)
            / scale
    };
    (fs, snap(fs * 0.6), snap(fs * if mac { 1.32 } else { 1.34 }))
}

// The drawable and glyph masks both occupy whole physical pixels. With
// fractional DPI, dividing logical floats may count 45.999996 as 45.
pub(super) fn whole_cells(available: f32, cell: f32, scale: f32, minimum: u16) -> u16 {
    let extent = (available * scale).round() as u32;
    let pitch = ((cell * scale).round() as u32).max(1);
    (extent / pitch).clamp(minimum as u32, 512) as u16
}

pub(super) fn centered_origin(start: f32, available: f32, used: f32, scale: f32) -> f32 {
    let unused = (available - used).max(0.);
    // Kitty puts the odd spare pixel on the trailing side.
    ((start * scale).round() + ((unused * scale).round() / 2.).floor()) / scale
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
    pico_core::viewport::fit(width, height, cols as f32 * cw, rows as f32 * ch).max(0.001)
}
#[cfg(test)]
mod viewport_tests {
    #[test]
    fn fractional_pixel_edges_keep_the_final_row() {
        let scale = 5. / 3.;
        let ch = 37. / scale;
        for n in 1..=120 {
            let edge = n as f32 * ch;
            assert_eq!(super::whole_cells(edge - 0.001, ch, scale, 1), n);
            assert_eq!(
                super::whole_cells(edge - 1. / scale, ch, scale, 1),
                (n - 1).max(1)
            );
        }
    }
    #[test]
    fn cursor_edges_match_mac_points_at_device_scale() {
        for (scale, beam, underline) in [(1., 2., 2.), (5. / 3., 3., 3.), (2., 3., 4.)] {
            assert_eq!((super::cursor_stroke(1.5, scale) * scale).round(), beam);
            assert_eq!((super::cursor_stroke(2., scale) * scale).round(), underline);
        }
    }
    #[test]
    fn mac_grid_at_retina_scale() {
        assert_eq!(super::cell_for(14.5, 2., true), (14.5, 9., 19.5));
        assert_eq!(super::centered_origin(28., 816., 799.5, 2.), 36.);
    }
    #[test]
    fn centers_each_split_independently() {
        let scale = 5. / 3.;
        // 84 complete 17px columns, five spare pixels at either edge.
        for start in [102., 1542.] {
            let x = super::centered_origin(start / scale, 1438. / scale, 1428. / scale, scale);
            assert_eq!((x * scale).round(), start + 5.);
        }
        assert_eq!(super::centered_origin(3., 100., 100., 1.), 3.);
        assert_eq!(super::centered_origin(7., 55., 44., 1.), 12.);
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
