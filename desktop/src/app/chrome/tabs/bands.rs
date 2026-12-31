//! A named run gets one badge and one underline. Keep workspace and shortcut
//! order even when the same host appears in several disjoint runs.
use super::*;
use crate::app::motion::{BandMotion, Block, TabCell, TabPositions, blend};
use std::ops::Range;

const PALETTE: [u32; 6] = [0x95b5ff, 0xf0bd7c, 0x96d2b2, 0xd2adf2, 0xef9c99, 0x87d0d9];
const BADGE_INK: u32 = 0x142344;
const PAD: f32 = 7.;
const GROUP_PAD: f32 = GAP * 3.;

struct Run {
    range: Range<usize>,
    badge: f32,
    folded: bool,
    color: Option<u32>,
}

fn measure(space: f32, start: usize, runs: &mut [Run]) -> TabPositions {
    let count = runs.iter().map(|r| r.range.len()).sum::<usize>();
    let visible = runs
        .iter()
        .filter(|r| !r.folded)
        .map(|r| r.range.len())
        .sum::<usize>();
    let overhead = runs
        .iter()
        .map(|r| {
            if r.badge == 0. {
                0.
            } else if r.folded {
                r.badge + GAP
            } else {
                r.badge + GAP * 2.
            }
        })
        .sum::<f32>();
    let mut available = space + GAP - overhead;
    let mut n = visible;
    // When the headings would displace tabs, use just the group lines.
    // A hidden badge must never leave its members inaccessible.
    if available < n as f32 * (MIN_TAB + GAP) {
        for run in runs.iter_mut() {
            run.badge = 0.;
            run.folded = false;
        }
        available = space + GAP;
        n = count;
    }
    // Keep the gutter inside the group's drag block. The outer edges
    // still meet a neighbouring tab after half a tab of pointer travel.
    let sides = runs
        .iter()
        .filter(|r| r.color.is_some())
        .map(|r| usize::from(r.range.start > 0) + usize::from(r.range.end < count || r.folded))
        .sum::<usize>();
    let pad = if sides == 0 {
        0.
    } else {
        ((available - n as f32 * (MIN_TAB + GAP)) / sides as f32).clamp(0., GROUP_PAD)
    };
    available -= sides as f32 * pad;
    let width = (available / n.max(1) as f32 - GAP).clamp(MIN_TAB, MAX_WIDTH);
    let mut cells = Vec::with_capacity(count);
    let mut left = 0.;
    let mut blocks = Vec::new();
    for run in runs {
        let edge = left;
        if run.color.is_some() && run.range.start > 0 {
            left += pad;
        }
        if run.folded {
            cells.resize(
                run.range.end,
                TabCell {
                    left,
                    width: run.badge,
                    folded: true,
                },
            );
            left += run.badge + GAP;
        } else {
            if run.badge > 0. {
                left += run.badge + GAP * 2.;
            }
            for _ in run.range.clone() {
                cells.push(TabCell {
                    left,
                    width,
                    folded: false,
                });
                left += width + GAP;
            }
        }
        if run.color.is_some() {
            if run.range.end < count {
                left += pad;
            }
            blocks.push(Block {
                tabs: start + run.range.start..start + run.range.end,
                left: edge,
                right: left - GAP,
                named: true,
            });
        } else {
            for i in run.range.clone() {
                blocks.push(Block {
                    tabs: start + i..start + i + 1,
                    left: cells[i].left,
                    right: cells[i].left + width,
                    named: false,
                });
            }
        }
    }
    TabPositions {
        blocks,
        slide: None,
        group_divider_offset: (GAP + pad) * 0.5,
        cells,
        width,
        start,
    }
}

fn badge_width(w: &Window, name: &str, em: f32) -> f32 {
    let mut face = font(".SystemUIFont");
    face.weight = FontWeight::SEMIBOLD;
    let run = TextRun {
        len: name.len(),
        font: face,
        color: rgb(BADGE_INK).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = w
        .text_system()
        .shape_line(name.to_owned().into(), px(em), &[run], None);
    (f32::from(line.width).ceil() + PAD * 2. + 1.).clamp(26., 120.)
}

impl Desktop {
    fn band_badge(
        group: &sidebar::Group,
        key: usize,
        width: f32,
        em: f32,
        color: u32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let host = group.host.clone();
        let menu_host = host.clone();
        let name = group.name.clone();
        let h = (em + 6.).clamp(16., H - 2.);
        div()
            .id(("band", key))
            .absolute()
            .top(px((BAR_HEIGHT - h) * 0.5))
            .w(px(width))
            .h(px(h))
            .px(px(PAD))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(rgb(color))
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(em))
            .text_color(rgb(BADGE_INK))
            .on_hover(cx.listener(move |s, over: &bool, _, cx| {
                if *over {
                    s.motion.badge_hover = Some(key);
                } else if s.motion.badge_hover == Some(key) {
                    s.motion.badge_hover = None;
                }
                cx.notify();
            }))
            .child(div().min_w_0().truncate().child(name.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let title = name.clone();
                    move |s, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        s.press_group(key, host.clone(), &title, e.position);
                        cx.notify()
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    s.popup(
                        Layer::GroupMenu(menu_host.clone(), name.clone(), e.position),
                        w,
                        cx,
                    );
                }),
            )
    }

    pub(super) fn layout_bands(
        &mut self,
        rail: &mut Div,
        lifted: &mut Div,
        labels: &mut [Label],
        space: f32,
        w: &mut Window,
        cx: &mut Context<Self>,
        now: std::time::Instant,
        snap: bool,
    ) -> TabPositions {
        let mut groups = self.host_groups(cx);
        groups.sort_by_key(|g| g.tabs.iter().map(|&i| self.tabs[i].key).min());
        let mut ids = vec![0; labels.len()];
        let mut palette = PALETTE.into_iter().cycle();
        let mut colors = Vec::with_capacity(groups.len());
        for (id, group) in groups.iter().enumerate() {
            let named = group.host.named(groups.len() > 1);
            colors.push(if named { palette.next() } else { None });
            for &index in &group.tabs {
                if (self.tab_start..self.tab_start + ids.len()).contains(&index) {
                    ids[index - self.tab_start] = id;
                }
            }
        }
        let active = ids[self.tab - self.tab_start];
        self.sidebar
            .reveal(self.tabs[self.tab].key, &groups[active].host);
        let em = self.settings.tab_font_size * 0.93;
        let mut runs = Vec::new();
        let mut first = 0;
        for chunk in ids.chunk_by(|a, b| a == b) {
            let id = chunk[0];
            let group = &groups[id];
            let color = colors[id];
            runs.push(Run {
                range: first..first + chunk.len(),
                color,
                badge: color.map_or(0., |_| badge_width(w, &group.name, em)),
                folded: color.is_some() && self.sidebar.is_folded(&group.host),
            });
            first += chunk.len();
        }
        let mut pos = measure(space, self.tab_start, &mut runs);
        // At either viewport edge a visible badge can also own offscreen
        // members. Move the complete run, even when its last tabs are clipped.
        if let Some(first) = pos.blocks.first_mut().filter(|b| b.named) {
            let members = &groups[ids[0]].tabs;
            while first.tabs.start > 0 && members.binary_search(&(first.tabs.start - 1)).is_ok() {
                first.tabs.start -= 1;
            }
        }
        if let Some(last) = pos.blocks.last_mut().filter(|b| b.named) {
            let members = &groups[ids[ids.len() - 1]].tabs;
            while members.binary_search(&last.tabs.end).is_ok() {
                last.tabs.end += 1;
            }
        }
        if let Some(Drag::Tab { group: Some(g), .. }) = &self.drag {
            pos.slide = g.slide.clone();
        }
        // A host can occupy several disjoint runs. A tab reorder within a
        // run must not reset its animation when the first tab changes.
        let mut occurrences = vec![0; groups.len()];
        for run in runs {
            let first = run.range.start;
            let last = run.range.end - 1;
            let left = pos.cells[first].left;
            if let Some(color) = run.color {
                let x = if run.folded || run.badge == 0. {
                    left
                } else {
                    left - run.badge - 2. * GAP
                };
                let id = ids[first];
                let group = &groups[id];
                let key = labels[first].key;
                let hovered = self.motion.badge_hover == Some(key);
                let track = self
                    .motion
                    .bands
                    .entry((group.host.clone(), occurrences[id]))
                    .or_insert_with(|| BandMotion::new(x, now));
                occurrences[id] += 1;
                let right = if run.folded {
                    x
                } else {
                    pos.cells[last].left + pos.width
                };
                let (dx, held) = pos
                    .slide
                    .as_ref()
                    .map_or((0., false), |s| s.offset(labels[first].index));
                let frame = track.sample(x + dx, right + dx, hovered || held, now, snap || held);
                let rail = if held { &mut *lifted } else { &mut *rail };
                if held {
                    rail.extend([div()
                        .absolute()
                        .top(px(1.))
                        .bottom_0()
                        .left(px(frame.left - 2.))
                        .w(px(frame.width.max(run.badge) + 4.))
                        .rounded(px(6.))
                        .bg(rgb(blend(0x303136, color, 0.09)))
                        .shadow_md()
                        .into_any_element()]);
                }
                if frame.moving {
                    w.request_animation_frame();
                }
                // Boundaries follow the animated group, even when folded
                // or next to the active tab. Adjacent groups share one line.
                if !held {
                    if first > 0 {
                        let prev = pos.cells[first - 1];
                        let gap = x - (prev.left + prev.width);
                        rail.extend([tab_divider(
                            w.scale_factor(),
                            frame.left - gap * 0.5,
                            1.,
                            1.,
                        )]);
                    }
                    // Position from the group edge, independent of the add button's
                    // hit area. An expanded final tab draws its own divider.
                    let before_add = last + 1 == labels.len();
                    if (before_add && run.folded)
                        || (!before_add && colors[ids[last + 1]].is_none())
                    {
                        rail.extend([tab_divider(
                            w.scale_factor(),
                            frame.left + frame.width.max(run.badge) + pos.group_divider_offset,
                            if before_add { 1. - frame.open } else { 1. },
                            1.,
                        )]);
                    }
                }
                if run.badge > 0. {
                    let badge = Self::band_badge(
                        group,
                        key,
                        run.badge,
                        em,
                        blend(color, 0xffffff, frame.hover * 0.23),
                        cx,
                    )
                    .left(px(frame.left));
                    rail.extend([badge.into_any_element()]);
                }
                if frame.width > 0.5 {
                    rail.extend([div()
                        .absolute()
                        .bottom_0()
                        .left(px(frame.left))
                        .w(px(frame.width))
                        .h(px(2.))
                        .rounded_full()
                        .bg(rgb(color))
                        .opacity(frame.open)
                        .into_any_element()]);
                }
                for label in &mut labels[run.range.clone()] {
                    label.accent = color;
                }
            } else if pos.width >= 112. {
                for label in &mut labels[run.range.clone()] {
                    let tab = &self.tabs[label.index];
                    let pane = tab.active.read(cx);
                    if tab.custom_title.is_none()
                        && !pane.previewing()
                        && let Some(path) = pane.tab_directory(&label.title)
                    {
                        let name = path
                            .rsplit('/')
                            .next()
                            .filter(|n| !n.is_empty())
                            .unwrap_or(&path);
                        if name != label.title {
                            label.directory = Some(name.to_owned());
                        }
                    }
                }
            }
            // The final tab owns the divider before +, just like a divider
            // between tabs. Group boundaries are painted separately above.
            for i in first..=last {
                labels[i].divider = !labels[i].active
                    && (i + 1 == labels.len() || (i < last && !labels[i + 1].active));
            }
        }
        self.motion.bands.retain(|(host, n), _| {
            groups
                .iter()
                .zip(&occurrences)
                .any(|(g, count)| &g.host == host && n < count)
        });
        pos
    }
}

#[cfg(test)]
mod tests {
    use super::{GAP, GROUP_PAD, MAX_WIDTH, PALETTE, Run, measure};
    fn runs(folded: bool) -> [Run; 3] {
        [
            Run {
                range: 0..2,
                badge: 0.,
                folded: false,
                color: None,
            },
            Run {
                range: 2..4,
                badge: 56.,
                folded,
                color: Some(PALETTE[0]),
            },
            Run {
                range: 4..6,
                badge: 0.,
                folded: false,
                color: None,
            },
        ]
    }
    #[test]
    fn plain_runs_have_no_heading_or_group_padding() {
        let mut r = runs(false);
        let p = measure(1050., 0, &mut r);
        assert_eq!(p.cells[0].left, 0.);
        assert!(
            (p.cells[2].left - (p.width + GAP) * 2. - GROUP_PAD - 56. - 2. * GAP).abs() < 0.001
        );
        assert!((p.cells[4].left - p.cells[3].left - p.width - GAP - GROUP_PAD).abs() < 0.001);
        for i in 0..6 {
            for j in 0..6 {
                assert_eq!(p.nearest(i, p.cells[j].left - p.cells[i].left, 6), j);
            }
        }
        assert_eq!(measure(950., 0, &mut r[..1]).width, MAX_WIDTH);
    }
    #[test]
    fn group_gutters_match_when_open_or_closed() {
        for folded in [false, true] {
            let p = measure(1250., 0, &mut runs(folded));
            let badge = p.cells[2].left - if folded { 0. } else { 56. + GAP * 2. };
            let left = badge - p.cells[1].left - p.cells[1].width;
            let right = p.cells[4].left - p.cells[3].left - p.cells[3].width;
            assert!((left - right).abs() < 0.001);
            assert!((left - GROUP_PAD - GAP).abs() < 0.001);
            assert!((p.cells[1].left - p.cells[0].width - GAP).abs() < 0.001);
        }
    }
    #[test]
    fn folded_group_divider_matches_with_tab_or_add_button_after_it() {
        let middle = measure(1250., 0, &mut runs(true));
        let edge = middle.cells[3].left + middle.cells[3].width;
        let offset = (middle.cells[4].left - edge) * 0.5;
        let tail = measure(1250., 0, &mut runs(true)[..2]);
        assert!((tail.group_divider_offset - offset).abs() < 0.001);
        assert!((tail.end() - edge).abs() < 0.001);
        assert!((tail.plus_left() - middle.cells[4].left).abs() < 0.001);
        // In a narrow strip, the badge must still be centered between dividers.
        let narrow = measure(
            2. * super::MIN_TAB + 56. + 3. * GAP,
            0,
            &mut runs(true)[..2],
        );
        let left_gap = narrow.cells[2].left - narrow.cells[1].left - narrow.cells[1].width;
        assert!((narrow.group_divider_offset - left_gap * 0.5).abs() < 0.001);
    }
    #[test]
    fn add_button_and_next_tab_have_the_same_left_edge() {
        for space in [1250., 540.] {
            let mut r = runs(false);
            for n in [1, 2] {
                let p = measure(space, 0, &mut r[..n]);
                let gap = p.cells[1].left - p.cells[0].left - p.cells[0].width;
                assert!((p.plus_left() - p.end() - gap).abs() < 0.001);
                assert!(p.plus_left() <= space + GAP + 0.001);
            }
        }
    }
    #[test]
    fn before_group_is_distinct_from_joining_the_first_tab() {
        for folded in [false, true] {
            let p = measure(1250., 3, &mut runs(folded));
            let b = &p.blocks[2];
            assert_eq!(b.tabs, 5..7);
            assert_eq!(p.before_group(b.left - GAP), Some(5));
            assert_eq!(p.before_group(b.left + 24.), Some(5));
            assert_eq!(p.before_group(b.right + GAP), None);
            if !folded {
                assert_eq!(p.before_group(p.cells[2].center()), None);
            }
        }
    }
    #[test]
    fn half_a_tab_joins_either_edge_before_reordering() {
        use crate::app::motion::GroupTarget::*;
        for space in [1250., 640.] {
            let p = measure(space, 3, &mut runs(false));
            for (i, dir, member) in [(1, 1., 5), (4, -1., 6)] {
                let start = p.start + i;
                let from = p.cells[i].center();
                let drop_at = |dx| p.grouped_drop(start, dx, from + dx, 9);
                let half = dir * p.width * 0.5;
                assert_eq!(drop_at(half), (start, Member(member)));
                assert_eq!(drop_at(half + dir * 4.), (start, Member(member)));
                let to = p.cells[member - p.start].center() - from;
                assert_eq!(drop_at(to - dir * 2.), (start, Member(member)));
                assert_eq!(drop_at(to + dir * 2.), (member, Member(start)));
                assert_eq!(drop_at(0.), (start, Keep));
            }
        }
    }

    #[test]
    fn before_badge_and_group_interior_stay_distinct() {
        use crate::app::motion::GroupTarget::*;
        let p = measure(1250., 0, &mut runs(false));
        let from = p.cells[5].center();
        let badge = p.blocks[2].left + 20.;
        assert_eq!(p.grouped_drop(5, badge - from, badge, 6), (2, Outside));
        let middle = p.cells[3].center() - 4.;
        assert_eq!(p.grouped_drop(5, middle - from, middle, 6), (3, Member(4)));
        assert_eq!(
            p.grouped_drop(4, -p.width * 0.49, p.cells[4].center() - p.width * 0.49, 6),
            (4, Keep)
        );
        assert_eq!(
            p.grouped_drop(1, p.width * 0.49, p.cells[1].center() + p.width * 0.49, 6),
            (1, Outside)
        );
    }

    #[test]
    fn badges_only_shrink_tabs_when_the_row_is_full() {
        let full = MAX_WIDTH * 6. + GAP * 5. + 56. + GAP * 2. + GROUP_PAD * 2.;
        for (space, width) in [(full + 90., MAX_WIDTH), (full - 30., MAX_WIDTH - 5.)] {
            let p = measure(space, 0, &mut runs(false));
            assert!(p.cells.iter().all(|c| (c.width - width).abs() < 0.001));
            assert!(p.end() <= space + 0.001);
        }
    }
    #[test]
    fn folded_runs_share_only_the_badge_and_release_their_space() {
        let p = measure(1050., 0, &mut runs(true));
        assert!(p.cells[2].folded && p.cells[3].folded);
        assert_eq!(p.cells[2].left, p.cells[3].left);
        assert!((p.cells[4].left - p.cells[2].left - 56. - GAP - GROUP_PAD).abs() < 0.001);
        assert_eq!(p.nearest(1, p.cells[4].left - p.cells[1].left, 6), 4);
        let all = measure(
            400.,
            0,
            &mut [Run {
                range: 0..3,
                badge: 49.,
                folded: true,
                color: Some(PALETTE[0]),
            }],
        );
        assert_eq!(all.end(), 49.);
    }
    #[test]
    fn compact_mode_never_hides_both_badges_and_tabs() {
        let mut r = runs(false);
        let space = (super::MIN_TAB + GAP) * 6.;
        let p = measure(space, 2, &mut r);
        assert_eq!(r[1].badge, 0.);
        assert!(p.end() <= space + 0.01);
        assert_eq!(p.nearest(2, -p.width, 10), 1);
        assert_eq!(p.nearest(7, p.width, 10), 8);
    }
}
