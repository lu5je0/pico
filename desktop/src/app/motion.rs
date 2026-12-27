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
    200.
} else {
    700. / 3.
};

#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    start: Instant,
}
impl Tween {
    fn new(value: f32, now: Instant) -> Self {
        Self {
            from: value,
            to: value,
            start: now,
        }
    }
    fn at(&self, now: Instant) -> f32 {
        if self.from == self.to {
            return self.to;
        }
        let u = 1.
            - (now.saturating_duration_since(self.start).as_secs_f32() / DURATION.as_secs_f32())
                .min(1.);
        self.to + (self.from - self.to) * u * u * u
    }
    fn update(&mut self, to: f32, now: Instant, snap: bool) -> f32 {
        if snap {
            *self = Self::new(to, now)
        } else if self.to != to {
            *self = Self {
                from: self.at(now),
                to,
                start: now,
            }
        }
        self.at(now)
    }
    fn running(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.start) < DURATION
    }
}
fn blend(a: u32, b: u32, t: f32) -> u32 {
    let channel = |s| {
        let start = ((a >> s) & 255u32) as f32;
        let end = ((b >> s) & 255u32) as f32;
        ((start + (end - start) * t).round() as u32) << s
    };
    channel(16) | channel(8) | channel(0)
}

#[derive(Clone)]
pub struct Label {
    pub key: usize,
    pub index: usize,
    pub title: String,
    pub active: bool,
    pub dot: Option<u32>,
}
pub struct Chip {
    pub label: Label,
    pub x: f32,
    pub width: f32,
    pub opacity: f32,
    pub fg: u32,
    pub bg: u32,
    pub closing: bool,
}
struct Slot {
    label: Label,
    x: Tween,
    width: Tween,
    opacity: Tween,
    glow: Tween,
    highlight: Tween,
    closing: bool,
}
#[derive(Default)]
pub struct Motion {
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
    pub fn sample(
        &mut self,
        labels: Vec<Label>,
        layout: (f32, f32, usize),
        tw: f32,
        drag: Option<(usize, f32)>,
        now: Instant,
    ) -> Strip {
        let snap = self.last_layout != Some(layout);
        self.last_layout = Some(layout);
        let mut old = std::mem::take(&mut self.slots);
        let mut target = 0.;
        for label in labels {
            let active = label.active as u8 as f32;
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
                    glow: Tween::new(active, now),
                    highlight: Tween::new(active, now),
                    closing: false,
                }
            };
            slot.closing = false;
            let held = drag.filter(|(key, _)| *key == slot.label.key);
            slot.x
                .update(held.map_or(target, |(_, x)| x), now, snap || held.is_some());
            slot.width.update(tw, now, snap);
            slot.opacity.update(1., now, snap);
            let hovered = self.hover == Some(slot.label.key);
            slot.glow.update(
                if slot.label.active {
                    1.
                } else if hovered {
                    0.45
                } else {
                    0.
                },
                now,
                snap || (!slot.label.active && slot.highlight.to == 1.),
            );
            slot.highlight
                .update(active, now, snap || !slot.label.active);
            self.slots.push(slot);
            target += tw + GAP;
        }
        if !snap {
            for mut slot in old {
                slot.closing = true;
                if slot.opacity.update(0., now, false) > 0. {
                    self.slots.push(slot)
                }
            }
        }
        let (pos, tint) = self
            .plus
            .get_or_insert_with(|| (Tween::new(target, now), Tween::new(0., now)));
        let plus = pos.update(target, now, snap);
        let tint_value = tint.update(self.plus_hover as u8 as f32, now, snap);
        let mut moving = pos.running(now) || tint.running(now);
        let mut chips = Vec::with_capacity(self.slots.len());
        for s in &self.slots {
            moving |= [s.x, s.width, s.opacity, s.glow, s.highlight]
                .iter()
                .any(|a| a.running(now));
            chips.push(Chip {
                label: s.label.clone(),
                x: s.x.at(now),
                width: s.width.at(now),
                opacity: s.opacity.at(now),
                bg: blend(0x48494c, 0x626366, s.glow.at(now)),
                fg: blend(0xa9aaac, 0xf0f0f1, s.highlight.at(now)),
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
            })
            .collect()
    }
    #[test]
    fn move_fade_and_resize() {
        let now = Instant::now();
        let half = now + DURATION / 2;
        let mut m = Motion::default();
        let layout = (900., 1., 0);
        assert!(!m.sample(tabs(&[1]), layout, 200., None, now).moving);
        assert_eq!(
            m.sample(tabs(&[1, 2]), layout, 200., None, now).chips[1].opacity,
            0.
        );
        let s = m.sample(tabs(&[1, 2]), layout, 200., None, half);
        assert_eq!(s.chips[1].opacity, 0.875);
        assert!(s.moving);
        let s = m.sample(tabs(&[2]), layout, 200., None, half);
        assert!(s.chips[1].closing);
        assert_eq!(s.chips[0].x, 200. + GAP);
        let s = m.sample(tabs(&[2]), (600., 1., 0), 150., None, half);
        assert_eq!(s.chips.len(), 1);
        assert!(!s.moving);
        assert_eq!(s.chips[0].width, 150.);
        assert_eq!(s.chips[0].x, 0.);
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
