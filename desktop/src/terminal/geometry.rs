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
    if mac {
        // Retina Kitty rounds the two vertical metrics separately. Keep
        // JetBrains Mono's 600/1000 advance as a ratio: 25 * 0.6f32
        // can land just above 15 and ceil to a spurious 16th pixel.
        let em = pt * scale;
        let width = (em * 600. / 1000.).ceil();
        let height = (em * 1020. / 1000.).round() + (em * 300. / 1000.).round();
        return (pt, width.max(1.) / scale, height.max(1.) / scale);
    }
    let fs = pt * 96. / 72.;
    let snap = |v: f32| (v * scale).round().max(1.) / scale;
    (fs, snap(fs * 0.6), snap(fs * 1.34))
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

// Center the advance, not the ink. This keeps punctuation and combining
// marks in their designed positions. Never shift a wider glyph left of its cell.
pub(super) fn wide_inset(cell: f32, advance: f32, scale: f32) -> f32 {
    ((cell - advance * 0.5).max(0.) * scale).round() / scale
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
        // Physical cell extents measured on Retina at the same font sizes.
        for (pt, width, height) in [
            (11., 14., 29.),
            (12., 15., 31.),
            (12.5, 15., 34.),
            (13., 16., 35.),
            (13.5, 17., 36.),
            (14., 17., 37.),
            (14.5, 18., 39.),
            (15., 18., 40.),
            (16., 20., 43.),
        ] {
            assert_eq!(super::cell_for(pt, 2., true), (pt, width / 2., height / 2.));
        }
        assert_eq!(super::centered_origin(28., 816., 799.5, 2.), 36.);
    }
    #[test]
    fn wide_text_is_centered_to_the_nearest_device_pixel() {
        for (pt, scale, mac) in [(12.5, 5. / 3., false), (14., 2., true), (11., 1., false)] {
            let (fs, cw, _) = super::cell_for(pt, scale, mac);
            for fit in [1., 0.68] {
                let left = super::wide_inset(cw * fit, fs * fit, scale) * scale;
                let right = (2. * cw - fs) * fit * scale - left;
                assert_eq!(left, left.round());
                assert!((left - right).abs() <= 1.001);
            }
        }
        assert_eq!(super::wide_inset(10., 20., 2.), 0.);
        assert_eq!(super::wide_inset(10., 21., 2.), 0.);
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
