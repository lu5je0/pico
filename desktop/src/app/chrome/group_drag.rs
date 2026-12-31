//! Freeze block edges while dragging. Only the presentation moves until
//! mouse-up, so Escape, lost focus and a failed window handoff are harmless.
use super::*;
use crate::app::motion::{Block, GAP, Slide, TabPositions};

pub struct GroupDrag {
    pub(super) host: Host,
    pub(super) keys: Vec<usize>,
    pub(super) title: String,
    pub(super) moving: bool,
    pub(super) slide: Option<Slide>,
    block: Block,
}

impl GroupDrag {
    pub(super) fn valid(&self, tabs: &[Tab]) -> bool {
        tabs.get(self.block.tabs.clone())
            .is_some_and(|ts| ts.iter().map(|t| t.key).eq(self.keys.iter().copied()))
    }

    pub(super) fn update(&mut self, slots: &TabPositions, dx: f32) {
        self.slide = Some(plan(&self.block, &slots.blocks, dx));
    }
}

// Cross the midpoint of the next whole block with the leading edge.
// A folded group counts as one badge regardless of how many tabs it owns.
fn plan(source: &Block, blocks: &[Block], dx: f32) -> Slide {
    let left = blocks.first().unwrap().left;
    let right = blocks.last().unwrap().right;
    let dx = dx.clamp(left - source.left, right - source.right);
    let range = source.tabs.clone();
    let mut crossed = range.start..range.start;
    let span = source.right - source.left + GAP;
    if dx > 0. {
        crossed = range.end..range.end;
        for b in blocks.iter().filter(|b| b.tabs.start >= range.end) {
            if source.right + dx < b.center() {
                break;
            }
            crossed.end = b.tabs.end;
        }
    } else {
        for b in blocks.iter().rev().filter(|b| b.tabs.end <= range.start) {
            if source.left + dx > b.center() {
                break;
            }
            crossed.start = b.tabs.start;
        }
    }
    Slide {
        held: range,
        dx,
        crossed,
        shift: if dx > 0. { -span } else { span },
    }
}

fn commit<T>(tabs: &mut [T], slide: &Slide) {
    if slide.crossed.is_empty() {
        return;
    }
    if slide.held.start < slide.crossed.start {
        tabs[slide.held.start..slide.crossed.end].rotate_left(slide.held.len());
    } else {
        tabs[slide.crossed.start..slide.held.end].rotate_right(slide.held.len());
    }
}

impl Desktop {
    pub(super) fn press_group(&mut self, key: usize, host: Host, name: &str, press: Point<Pixels>) {
        let slots = &self.rail.positions;
        let Some(block) = slots
            .blocks
            .iter()
            .find(|b| b.named && self.tabs.get(b.tabs.start).is_some_and(|t| t.key == key))
        else {
            return;
        };
        let Some(members) = self.tabs.get(block.tabs.clone()) else {
            return;
        };
        let group = GroupDrag {
            host,
            title: format!("{} · {} 个标签", name, members.len()),
            keys: members.iter().map(|t| t.key).collect(),
            moving: false,
            slide: None,
            block: block.clone(),
        };
        self.drag = Some(Drag::Tab {
            key,
            origin: block.left,
            start: block.tabs.start,
            press,
            slots: slots.clone(),
            group: Some(Box::new(group)),
            target: motion::GroupTarget::Keep,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            preview: None,
        });
    }

    pub(super) fn finish_group(
        &mut self,
        g: GroupDrag,
        at: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !g.valid(&self.tabs) {
            return;
        }
        if !g.moving {
            self.sidebar.toggle_fold(&g.host);
            if self.sidebar.is_folded(&g.host) {
                let groups = self.host_groups(cx);
                if groups
                    .iter()
                    .any(|group| group.host == g.host && group.tabs.contains(&self.tab))
                {
                    let next = groups
                        .iter()
                        .filter(|group| !self.sidebar.is_folded(&group.host))
                        .flat_map(|group| group.tabs.iter().copied())
                        .min_by_key(|&i| (i < self.tab, i.abs_diff(self.tab)));
                    if let Some(i) = next {
                        self.switch(i, w, cx);
                    }
                }
            }
        } else if !self.rail.inside(at) {
            self.drop_tabs(g.keys, true, at, w, cx);
        } else if let Some(slide) = g.slide {
            if slide.crossed.end > self.tabs.len() {
                return;
            }
            let active = self.tabs[self.tab].key;
            commit(&mut self.tabs, &slide);
            self.tab = self.tabs.iter().position(|t| t.key == active).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Block, commit, plan};
    #[test]
    fn badge_line_and_all_members_follow_the_same_offset() {
        let blocks = [
            Block {
                tabs: 0..3,
                left: 0.,
                right: 330.,
                named: true,
            },
            Block {
                tabs: 3..4,
                left: 335.,
                right: 435.,
                named: false,
            },
            Block {
                tabs: 4..5,
                left: 440.,
                right: 540.,
                named: false,
            },
        ];
        let slide = plan(&blocks[0], &blocks, 72.);
        for i in 0..3 {
            assert_eq!(slide.offset(i), (72., true));
        }
        assert_eq!(slide.offset(3), (-330. - super::GAP, false));
        assert_eq!(slide.offset(4), (0., false));
        let mut tabs = [1, 2, 3, 4, 5];
        commit(&mut tabs, &plan(&blocks[0], &blocks, 0.));
        assert_eq!(tabs, [1, 2, 3, 4, 5]);
    }
    #[test]
    fn crossing_groups_keeps_members_together_in_both_directions() {
        let blocks = [
            Block {
                tabs: 0..1,
                left: 0.,
                right: 100.,
                named: false,
            },
            Block {
                tabs: 1..3,
                left: 105.,
                right: 335.,
                named: true,
            },
            Block {
                tabs: 3..6,
                left: 340.,
                right: 390.,
                named: true,
            },
        ];
        let mut tabs = [0, 1, 2, 3, 4, 5];
        let barely = plan(&blocks[1], &blocks, 29.);
        assert!(barely.crossed.is_empty());
        let right = plan(&blocks[1], &blocks, 32.);
        assert_eq!(right.crossed, 3..6);
        commit(&mut tabs, &right);
        assert_eq!(tabs, [0, 3, 4, 5, 1, 2]);
        let left = plan(&blocks[1], &blocks, -1000.);
        let mut tabs = [0, 1, 2, 3, 4, 5];
        commit(&mut tabs, &left);
        assert_eq!(tabs, [1, 2, 0, 3, 4, 5]);
        assert_eq!(left.dx, -105.);
    }
}
