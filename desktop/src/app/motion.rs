//! Titlebar animation independent of terminal rendering. Retired tabs retain only
//! their presentation data, so a fade never prolongs the SSH connection.
use std::time::{Duration, Instant};

const DURATION: Duration = Duration::from_millis(180);
pub const GAP: f32 = if cfg!(target_os = "macos") {
    4.
} else {
    14. / 3.
};
pub const PLUS_WIDTH: f32 = if cfg!(target_os = "macos") {
    28.
} else {
    98. / 3.
};
pub const MAX_WIDTH: f32 = if cfg!(target_os = "macos") {
    147.
} else {
    171.5
};

// All hit tests and animations use the same tab edges. Group headings take
// space but never own a tab index. Freeze the positions on mouse-down so
// regrouping during a drag can't feed back into the insertion point.
#[derive(Clone, Default)]
pub(super) struct TabPositions {
    pub width: f32,
    pub start: usize,
    pub cells: Vec<TabCell>,
    pub group_divider_offset: f32,
    pub blocks: Vec<Block>,
    pub slide: Option<Slide>,
}

#[derive(Clone)]
pub(super) struct Block {
    pub tabs: std::ops::Range<usize>,
    pub left: f32,
    pub right: f32,
    pub named: bool,
}
impl Block {
    pub fn center(&self) -> f32 {
        (self.left + self.right) * 0.5
    }
}

#[derive(Clone)]
pub(super) struct Slide {
    pub held: std::ops::Range<usize>,
    pub crossed: std::ops::Range<usize>,
    pub dx: f32,
    pub shift: f32,
}
impl Slide {
    pub fn offset(&self, index: usize) -> (f32, bool) {
        if self.held.contains(&index) {
            (self.dx, true)
        } else if self.crossed.contains(&index) {
            (self.shift, false)
        } else {
            (0., false)
        }
    }
}

// A collapsed run shares one badge hit box while retaining the original
// indices used by keyboard navigation, tab menus and cross-window drops.
#[derive(Clone, Copy)]
pub(super) struct TabCell {
    pub left: f32,
    pub width: f32,
    pub folded: bool,
}

impl TabCell {
    pub fn center(&self) -> f32 {
        self.left + self.width * 0.5
    }
}

// Group membership is independent of reordering. At an outer edge a
// dragged tab can join a group without changing its index at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupTarget {
    Keep,
    Outside,
    // Index of a group member after the dragged tab has been inserted.
    Member(usize),
}

impl TabPositions {
    #[cfg(test)]
    pub fn new(width: f32, start: usize, headings: impl IntoIterator<Item = f32>) -> Self {
        let mut next = 0.;
        let cells = headings
            .into_iter()
            .map(|heading| {
                let left = next + heading;
                next = left + width + GAP;
                TabCell {
                    left,
                    width,
                    folded: false,
                }
            })
            .collect();
        Self {
            width,
            start,
            cells,
            ..Self::default()
        }
    }

    pub fn end(&self) -> f32 {
        self.cells.last().map_or(0., |c| c.left + c.width)
    }

    // The add button occupies the next tab's slot, including the extra
    // gutter if the preceding item is a folded group badge.
    pub fn plus_left(&self) -> f32 {
        let gap = if self.cells.last().is_some_and(|c| c.folded) {
            2. * self.group_divider_offset
        } else {
            GAP
        };
        self.end() + gap
    }

    // The badge and its leading gap are a separate insertion target.
    // A tab placed here stays outside the group, including at index zero.
    pub fn before_group(&self, x: f32) -> Option<usize> {
        self.blocks
            .iter()
            .find(|b| {
                if !b.named {
                    return false;
                }
                let first = self.cells[b.tabs.start.saturating_sub(self.start)];
                let end = if first.folded { b.right } else { first.left };
                (b.left == 0. || x >= b.left - GAP * 2.) && x < end
            })
            .map(|b| b.tabs.start)
    }

    pub fn grouped_drop(
        &self,
        start: usize,
        dx: f32,
        pointer: f32,
        count: usize,
    ) -> (usize, GroupTarget) {
        use GroupTarget::*;
        let origin = start
            .checked_sub(self.start)
            .and_then(|i| self.cells.get(i));
        if let Some(origin) = origin {
            // Use the dragged tab's center, independent of the grab point.
            // Crossing half a tab joins at the near edge. Only pass a
            // member when reaching its center, even with a wide badge.
            let center = origin.center() + dx;
            for b in self
                .blocks
                .iter()
                .filter(|b| b.named && b.tabs.end <= count)
            {
                if dx > 0. && start < b.tabs.start {
                    let first = self.cells[b.tabs.start - self.start];
                    if !first.folded && center >= b.left - GAP - 0.001 && center < first.center() {
                        return (b.tabs.start - 1, Member(b.tabs.start));
                    }
                } else if dx < 0. && start >= b.tabs.end {
                    let last = self.cells[b.tabs.end - 1 - self.start];
                    if !last.folded && center <= b.right + GAP + 0.001 && center > last.center() {
                        return (b.tabs.end, Member(b.tabs.end - 1));
                    }
                }
            }
        }
        if let Some(i) = self.before_group(pointer) {
            return (
                (i - usize::from(start < i)).min(count.saturating_sub(1)),
                Outside,
            );
        }
        let at = self.nearest(start, dx, count);
        let target = match at.cmp(&start) {
            std::cmp::Ordering::Less => Member(at + 1),
            std::cmp::Ordering::Greater => Member(at - 1),
            std::cmp::Ordering::Equal => Keep,
        };
        (at, target)
    }

    pub fn nearest(&self, index: usize, dx: f32, count: usize) -> usize {
        let step = self.width + GAP;
        let Some(origin) = index
            .checked_sub(self.start)
            .and_then(|i| self.cells.get(i))
        else {
            return index.min(count.saturating_sub(1));
        };
        let center = origin.center() + dx;
        let first = self.cells[0].center();
        let last = self.cells.last().unwrap().center();
        let dest = if center < first {
            self.start
                .saturating_sub(((first - center) / step).round() as usize)
        } else if center > last {
            self.start + self.cells.len() - 1 + ((center - last) / step).round() as usize
        } else {
            self.start
                + self
                    .cells
                    .windows(2)
                    .take_while(|p| center >= (p[0].center() + p[1].center()) * 0.5)
                    .count()
        };
        dest.min(count.saturating_sub(1))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    smooth: bool,
}
impl Tween {
    pub(super) fn new(value: f32, now: Instant) -> Self {
        Self {
            from: value,
            to: value,
            start: now,
            smooth: false,
        }
    }
    fn at(&self, now: Instant) -> f32 {
        if now <= self.start {
            return self.from;
        }
        if self.from == self.to {
            return self.to;
        }
        let u = 1.
            - (now.saturating_duration_since(self.start).as_secs_f32() / DURATION.as_secs_f32())
                .min(1.);
        let weight = if self.smooth {
            u * u * (3. - 2. * u)
        } else {
            u * u * u
        };
        self.to + (self.from - self.to) * weight
    }
    pub(super) fn update(&mut self, to: f32, now: Instant, snap: bool) -> f32 {
        if snap {
            *self = Self {
                smooth: self.smooth,
                ..Self::new(to, now)
            }
        } else if self.to != to {
            *self = Self {
                from: self.at(now),
                to,
                start: now,
                smooth: self.smooth,
            }
        }
        self.at(now)
    }
    pub(super) fn running(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.start) < DURATION
    }
}
pub(super) fn blend(a: u32, b: u32, t: f32) -> u32 {
    let channel = |s| {
        let start = ((a >> s) & 255u32) as f32;
        let end = ((b >> s) & 255u32) as f32;
        ((start + (end - start) * t).round() as u32) << s
    };
    channel(16) | channel(8) | channel(0)
}

// Both tab layouts share hover timing. Selection responds immediately, while
// a pointer passing over several tabs should barely light the intermediate ones.
pub(super) struct TabTint {
    selection: Tween,
    hover: Tween,
}
impl TabTint {
    pub(super) fn new(active: bool, now: Instant) -> Self {
        Self {
            selection: Tween::new(active as u8 as f32, now),
            hover: Tween {
                smooth: true,
                ..Tween::new(0., now)
            },
        }
    }
    pub(super) fn update(&mut self, active: bool, hovered: bool, now: Instant, snap: bool) {
        self.selection.update(active as u8 as f32, now, snap);
        self.hover.update(hovered as u8 as f32, now, snap);
    }
    pub(super) fn running(&self, now: Instant) -> bool {
        self.selection.running(now) || self.hover.running(now)
    }
    pub(super) fn color(
        &self,
        now: Instant,
        idle: u32,
        hovered: u32,
        active: u32,
        active_hovered: u32,
    ) -> u32 {
        let h = self.hover.at(now);
        blend(
            blend(idle, hovered, h),
            blend(active, active_hovered, h),
            self.selection.at(now),
        )
    }
    pub(super) fn close_opacity(&self, now: Instant) -> f32 {
        1. - (1. - self.selection.at(now)) * (1. - self.hover.at(now))
    }
}

#[derive(Clone)]
pub struct Label {
    pub key: usize,
    pub index: usize,
    pub title: String,
    pub active: bool,
    pub dot: Option<u32>,
    pub directory: Option<String>,
    pub accent: u32,
    pub divider: bool,
}
pub struct Chip {
    pub label: Label,
    pub x: f32,
    pub width: f32,
    pub opacity: f32,
    pub visible_width: f32,
    pub divider: f32,
    pub fg: u32,
    pub selection: f32,
    pub hover: f32,
    pub close_opacity: f32,
    pub close_color: u32,
    pub closing: bool,
}
struct Slot {
    label: Label,
    x: Tween,
    width: Tween,
    opacity: Tween,
    extent: Tween,
    divider: Tween,
    tint: TabTint,
    closing: bool,
}
// The badge and the underline use the same clock and easing as tab geometry.
// The underline contracts into the badge when the group is folded.
pub(super) struct BandMotion {
    left: Tween,
    right: Tween,
    open: Tween,
    hover: Tween,
}

pub(super) struct BandFrame {
    pub left: f32,
    pub width: f32,
    pub open: f32,
    pub hover: f32,
    pub moving: bool,
}

impl BandMotion {
    pub fn new(left: f32, now: Instant) -> Self {
        Self {
            left: Tween::new(left, now),
            right: Tween::new(left, now),
            open: Tween::new(0., now),
            hover: Tween {
                smooth: true,
                ..Tween::new(0., now)
            },
        }
    }
    pub fn sample(
        &mut self,
        left: f32,
        right: f32,
        hovered: bool,
        now: Instant,
        snap: bool,
    ) -> BandFrame {
        let x = self.left.update(left, now, snap);
        let end = self.right.update(right, now, snap);
        let open = self.open.update((right > left) as u8 as f32, now, snap);
        let hover = self.hover.update(hovered as u8 as f32, now, snap);
        BandFrame {
            left: x,
            width: (end - x).max(0.),
            open,
            hover,
            moving: [self.left, self.right, self.open, self.hover]
                .iter()
                .any(|t| t.running(now)),
        }
    }
}

#[derive(Default)]
pub struct Motion {
    pub(super) bands: std::collections::HashMap<(super::chrome::Host, usize), BandMotion>,
    pub(super) badge_hover: Option<usize>,
    last_layout: Option<(f32, f32, usize)>,
    slots: Vec<Slot>,
    plus: Option<(Tween, Tween)>,
    pub hover: Option<usize>,
    pub plus_hover: bool,
}
pub struct Strip {
    pub chips: Vec<Chip>,
    pub plus: f32,
    pub tint: f32,
    pub moving: bool,
}
impl Motion {
    pub fn should_snap(&self, layout: (f32, f32, usize)) -> bool {
        self.last_layout != Some(layout)
    }

    pub fn sample(
        &mut self,
        labels: Vec<Label>,
        layout: (f32, f32, usize),
        positions: &TabPositions,
        drag: Option<(usize, f32)>,
        now: Instant,
    ) -> Strip {
        let snap = self.should_snap(layout);
        self.last_layout = Some(layout);
        let mut old = std::mem::take(&mut self.slots);
        let tw = positions.width;
        debug_assert_eq!(positions.cells.len(), labels.len());
        for (label, cell) in labels.into_iter().zip(&positions.cells) {
            // Keep folded slots at the badge edge for a continuous reversal.
            // Their painted width can shrink independently of text layout.
            let target = if cell.folded {
                cell.left + cell.width + GAP
            } else {
                cell.left
            };
            let extent = if cell.folded { 0. } else { tw + GAP };
            let divider = label.divider && !cell.folded;
            let active = label.active;
            let mut slot = if let Some(i) = old.iter().position(|s| s.label.key == label.key) {
                let mut slot = old.swap_remove(i);
                slot.label = label;
                slot
            } else {
                Slot {
                    label,
                    x: Tween::new(target, now),
                    width: Tween::new(tw, now),
                    opacity: Tween::new(0., now),
                    extent: Tween::new(extent, now),
                    divider: Tween::new(0., now),
                    tint: TabTint::new(active, now),
                    closing: false,
                }
            };
            slot.closing = false;
            let held = drag.filter(|(key, _)| *key == slot.label.key);
            let (offset, lifted) = positions
                .slide
                .as_ref()
                .map_or((0., false), |s| s.offset(slot.label.index));
            slot.x.update(
                held.map_or(target + offset, |(_, x)| x),
                now,
                snap || lifted || held.is_some(),
            );
            slot.width.update(tw, now, snap);
            slot.extent.update(extent, now, snap);
            slot.divider.update(divider as u8 as f32, now, snap);
            slot.opacity.update((!cell.folded) as u8 as f32, now, snap);
            let hovered = !cell.folded && self.hover == Some(slot.label.key);
            slot.tint.update(active, hovered, now, snap);
            self.slots.push(slot);
        }
        if !snap {
            for mut slot in old {
                slot.closing = true;
                if slot.opacity.update(0., now, false) > 0. {
                    self.slots.push(slot)
                }
            }
        }
        let target = positions.plus_left();
        let (pos, tint) = self
            .plus
            .get_or_insert_with(|| (Tween::new(target, now), Tween::new(0., now)));
        let plus = pos.update(target, now, snap);
        let tint_value = tint.update(self.plus_hover as u8 as f32, now, snap);
        let mut moving = pos.running(now) || tint.running(now);
        let mut chips = Vec::with_capacity(self.slots.len());
        for s in &self.slots {
            moving |= s.tint.running(now)
                || [s.x, s.width, s.extent, s.opacity, s.divider]
                    .iter()
                    .any(|a| a.running(now));
            let visible_width = (s.extent.at(now) - GAP).max(0.);
            if visible_width < 0.5 {
                continue;
            }
            chips.push(Chip {
                label: s.label.clone(),
                x: s.x.at(now),
                width: s.width.at(now),
                opacity: s.opacity.at(now),
                visible_width,
                divider: s.divider.at(now),
                selection: s.tint.selection.at(now),
                hover: s.tint.hover.at(now),
                close_opacity: s.tint.close_opacity(now),
                fg: s.tint.color(now, 0xbcbec5, 0xe0e1e2, 0xfffaf6, 0xffffff),
                close_color: s.tint.color(now, 0x909195, 0xc2c2c3, 0xc2c2c3, 0xe0e1e2),
                closing: s.closing,
            })
        }
        if let Some((key, _)) = drag {
            chips.sort_by_key(|s| s.label.key == key)
        }
        Strip {
            chips,
            plus,
            tint: tint_value,
            moving,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tabs(ids: &[usize]) -> Vec<Label> {
        ids.iter()
            .enumerate()
            .map(|(index, &key)| Label {
                key,
                index,
                title: key.to_string(),
                active: index == 0,
                dot: None,
                directory: None,
                accent: 0xffb784,
                divider: false,
            })
            .collect()
    }
    #[test]
    fn move_fade_and_resize() {
        let now = Instant::now();
        let half = now + DURATION / 2;
        let mut m = Motion::default();
        let layout = (900., 1., 0);
        let one = TabPositions::new(200., 0, [0.]);
        let two = TabPositions::new(200., 0, [0., 0.]);
        assert!(!m.sample(tabs(&[1]), layout, &one, None, now).moving);
        assert_eq!(
            m.sample(tabs(&[1, 2]), layout, &two, None, now).chips[1].opacity,
            0.
        );
        let s = m.sample(tabs(&[1, 2]), layout, &two, None, half);
        assert_eq!(s.chips[1].opacity, 0.875);
        assert!(s.moving);
        let s = m.sample(tabs(&[2]), layout, &one, None, half);
        assert!(s.chips[1].closing);
        assert_eq!(s.chips[0].x, 200. + GAP);
        let s = m.sample(
            tabs(&[2]),
            (600., 1., 0),
            &TabPositions::new(150., 0, [0.]),
            None,
            half,
        );
        assert_eq!(s.chips.len(), 1);
        assert!(!s.moving);
        assert_eq!(s.chips[0].width, 150.);
        assert_eq!(s.chips[0].x, 0.);
    }
    #[test]
    fn hover_and_selection_fade_without_jumping_on_reversal() {
        let mut tint = TabTint::new(false, Instant::now());
        let start = Instant::now();
        let half = start + DURATION / 2;
        tint.update(false, true, start, false);
        assert_eq!(tint.close_opacity(start), 0.);
        assert_eq!(tint.close_opacity(half), 0.5);
        tint.update(false, false, half, false);
        assert_eq!(tint.close_opacity(half), 0.5);
        assert_eq!(tint.close_opacity(half + DURATION), 0.);
        assert!(!tint.running(half + DURATION));
        tint.update(true, false, half + DURATION, false);
        assert_eq!(tint.close_opacity(half + DURATION * 2), 1.);
        assert!(!tint.running(half + DURATION * 2));
    }
    #[test]
    fn fold_preserves_label_width_and_reverses_without_a_jump() {
        let now = Instant::now();
        let half = now + DURATION / 2;
        let layout = (900., 1., 0);
        let open = TabPositions::new(120., 0, [50. + 2. * GAP, 0., 0.]);
        let mut folded = open.clone();
        folded.cells[..2].fill(TabCell {
            left: 0.,
            width: 50.,
            folded: true,
        });
        folded.cells[2].left = 50. + GAP;
        let mut m = Motion::default();
        let mut frame = |pos: &TabPositions, t| m.sample(tabs(&[1, 2, 3]), layout, pos, None, t);
        frame(&open, now);
        frame(&folded, now);
        let a = frame(&folded, half);
        assert!(a.moving);
        for i in 0..2 {
            let tab = &a.chips[i];
            assert_eq!(tab.width, 120.);
            assert!((0. ..120.).contains(&tab.visible_width));
            assert!(tab.x + tab.visible_width <= a.chips[i + 1].x);
        }
        let b = frame(&open, half);
        assert_eq!(a.chips[1].visible_width, b.chips[1].visible_width);
        assert_eq!(a.chips[2].x, b.chips[2].x);
        let end = frame(&open, half + DURATION);
        assert!(!end.moving);
        assert_eq!(end.chips.len(), 3);
        frame(&folded, half + DURATION);
        let end = frame(&folded, half + DURATION * 2);
        assert!(!end.moving);
        assert_eq!(end.chips.len(), 1);
        assert_eq!(end.chips[0].label.key, 3);
    }

    #[test]
    fn badge_and_line_can_reverse_and_snap_on_resize() {
        let now = Instant::now();
        let half = now + DURATION / 2;
        let mut track = BandMotion::new(10., now);
        track.sample(10., 250., false, now, true);
        track.sample(30., 30., true, now, false);
        let a = track.sample(30., 30., true, half, false);
        assert!(a.moving && a.width > 0. && a.width < 240.);
        assert_eq!(a.hover, 0.5);
        let b = track.sample(10., 250., false, half, false);
        assert_eq!(a.left, b.left);
        assert_eq!(a.width, b.width);
        let c = track.sample(20., 120., false, half, true);
        assert!(!c.moving);
        assert_eq!((c.left, c.width, c.open), (20., 100., 1.));
    }

    #[test]
    fn interrupted_motion_continues_from_last_pixel() {
        let now = Instant::now();
        let mut t = Tween::new(0., now);
        t.update(80., now, false);
        assert_eq!(t.update(0., now + DURATION / 2, false), 70.);
        assert_eq!(t.at(now + DURATION * 2), 0.);
    }
}
