//! Keyboard-first local/SSH tab picker. Keep the target and the displayed
//! working directory together even if the shell changes directories meanwhile.
use super::*;
use crate::app::icons::icon;
use std::ops::Range;

const ROW_HEIGHT: f32 = 48.;
const VISIBLE_ROWS: f32 = 6.;

struct Entry {
    name: String,
    detail: String,
    route: String,
    op: Op,
}

struct Hit {
    index: usize,
    detail: bool,
    ranges: Vec<Range<usize>>,
    score: i32,
}

pub(in crate::app) struct Picker {
    field: Entity<Field>,
    _changes: Subscription,
    scroll: ScrollHandle,
    entries: Vec<Entry>,
    hits: Vec<Hit>,
}

// Read the scroll handle after layout so wheel and keyboard scrolling paint
// the thumb at the same offset as the rows, including on the first frame.
fn thumb(scroll: &ScrollHandle) -> Option<Bounds<Pixels>> {
    let view = scroll.bounds();
    let max = scroll.max_offset().height;
    if max <= px(0.) {
        return None;
    }
    let height = view.size.height;
    let length = (height * (height / (height + max)))
        .max(px(24.))
        .min(height);
    let top = view.top() + (height - length) * (-scroll.offset().y / max);
    Some(Bounds::new(
        point(view.right() + px(2.), top),
        size(px(4.), length),
    ))
}

impl Picker {
    pub(in crate::app) fn drag_scroll(&self, y: Pixels, grab: Pixels) {
        let Some(bar) = thumb(&self.scroll) else {
            return;
        };
        let view = self.scroll.bounds();
        let travel = view.size.height - bar.size.height;
        if travel > px(0.) {
            let fraction = ((y - view.top() - grab) / travel).clamp(0., 1.);
            self.scroll
                .set_offset(point(px(0.), -self.scroll.max_offset().height * fraction));
        }
    }

    fn scrollbar(&self, cx: &Context<Desktop>) -> impl IntoElement + use<> {
        let scroll = self.scroll.clone();
        div()
            .absolute()
            .right_0()
            .top(px(8.))
            .bottom(px(8.))
            .w(px(8.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &MouseDownEvent, _, cx| {
                    let Some(picker) = &s.picker else { return };
                    let Some(bar) = thumb(&picker.scroll) else {
                        return;
                    };
                    let y = e.position.y;
                    let grab = if (bar.top()..=bar.bottom()).contains(&y) {
                        y - bar.top()
                    } else {
                        let half = bar.size.height / 2.;
                        picker.drag_scroll(y, half);
                        half
                    };
                    s.drag = Some(Drag::PickerScroll { grab });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, w, _| {
                        if let Some(bar) = thumb(&scroll) {
                            w.paint_quad(fill(bar, rgb(0x858983)).corner_radii(px(2.)));
                        }
                    },
                )
                .size_full(),
            )
    }
}

// Prefer full words, then compact runs over dispersed matches. Return the
// original byte ranges for GPUI, including when the name contains CJK text.
fn fuzzy(text: &str, query: &[char]) -> Option<(i32, Vec<Range<usize>>)> {
    if query.is_empty() {
        return Some((0, vec![]));
    }
    let mut chars = text.char_indices().enumerate();
    let mut score = 0;
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut previous = 0;
    for &wanted in query {
        let (pos, (start, ch)) =
            chars.find(|(_, (_, c))| c.to_lowercase().next() == Some(wanted))?;
        let end = start + ch.len_utf8();
        let gap = pos - previous;
        if let Some(last) = ranges.last_mut()
            && gap == 0
        {
            score += 10;
            last.end = end;
        } else {
            if start == 0 {
                score += 16;
            } else if text[..start].ends_with(['-', '.', '_', '@', '/', ':']) {
                score += 8;
            }
            score -= gap.min(32) as i32;
            ranges.push(start..end);
        }
        previous = pos + 1;
    }
    if ranges.len() == 1 && ranges[0] == (0..text.len()) {
        score += 32;
    }
    Some((score, ranges))
}

fn matches(entries: &[Entry], text: &str) -> Vec<Hit> {
    let query: Vec<_> = text
        .trim()
        .chars()
        .filter_map(|c| c.to_lowercase().next())
        .collect();
    let mut hits: Vec<_> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, e)| {
            let (detail, (score, ranges)) = if let Some(hit) = fuzzy(&e.name, &query) {
                (false, hit)
            } else {
                (true, fuzzy(&e.detail, &query)?)
            };
            Some(Hit {
                index,
                detail,
                ranges,
                score,
            })
        })
        .collect();
    if !query.is_empty() {
        hits.sort_by_key(|hit| (hit.detail, std::cmp::Reverse(hit.score)));
    }
    hits
}

fn label(text: &str, ranges: &[Range<usize>]) -> StyledText {
    StyledText::new(text.to_owned()).with_highlights(ranges.iter().cloned().map(|range| {
        (
            range,
            HighlightStyle {
                color: Some(rgb(0xffcb88).into()),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
        )
    }))
}

fn entries(settings: &Settings, cwd: Option<PathBuf>) -> Vec<Entry> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = cwd.clone().or_else(|| std::env::current_dir().ok());
    let detail = path
        .map(|path| {
            let relative = home.as_ref().and_then(|h| path.strip_prefix(h).ok());
            match relative {
                Some(dir) if dir.as_os_str().is_empty() => "~".to_string(),
                Some(dir) => format!("~/{}", dir.display()),
                None => path.display().to_string(),
            }
        })
        .unwrap_or_default();
    let mut entries = vec![Entry {
        name: "本地终端".into(),
        detail,
        route: transport::login_shell()
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        op: Op::Local(cwd),
    }];
    entries.extend(settings.servers.iter().map(|p| {
        Entry {
            name: p.name.clone(),
            detail: items::address(p),
            route: settings
                .via(p)
                .map(|host| host.name.clone())
                .unwrap_or_default(),
            op: Op::Connect(p.id.clone()),
        }
    }));
    entries
}

impl Desktop {
    pub(super) fn new_tab_picker(&self, w: &mut Window, cx: &mut Context<Self>) -> Picker {
        let entries = entries(&self.settings, self.active().read(cx).cwd());
        let field = cx.new(Field::search);
        let changes = cx.observe(&field, |s, field, cx| {
            let Some(picker) = &mut s.picker else { return };
            if field != picker.field {
                return;
            }
            let query = field.read(cx).value();
            if s.filter != query {
                s.filter = query;
                s.message.clear();
                s.selected = 0;
                picker.hits = matches(&picker.entries, &s.filter);
                picker.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        field.read(cx).focus_handle(cx).focus(w);
        Picker {
            field,
            _changes: changes,
            scroll: ScrollHandle::new(),
            hits: matches(&entries, ""),
            entries,
        }
    }

    pub(super) fn picker_key(
        &mut self,
        key: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(picker) = &self.picker else {
            return false;
        };
        if picker.field.read(cx).composing() {
            return false;
        }
        let n = picker.hits.len().max(1);
        match key.key.as_str() {
            "escape" => self.dismiss(w, cx),
            "enter" => {
                if let Some(hit) = picker.hits.get(self.selected) {
                    self.perform(picker.entries[hit.index].op.clone(), w, cx);
                }
            }
            name => {
                let reverse = match name {
                    "up" => true,
                    "down" => false,
                    "tab" => key.modifiers.shift,
                    "p" | "n" if key.modifiers.control => name == "p",
                    _ => return false, // Field handles editing, pastes and IME.
                };
                self.selected = if self.menu_keyboard.is_none() {
                    if reverse { n - 1 } else { 0 }
                } else {
                    (self.selected + if reverse { n - 1 } else { 1 }) % n
                };
                self.menu_keyboard = Some(w.mouse_position());
                picker.scroll.scroll_to_item(self.selected);
                cx.notify();
            }
        }
        true
    }

    pub(super) fn render_picker(
        &self,
        width: f32,
        height: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let picker = self.picker.as_ref().expect("active new tab picker");
        let width = (width - 28.).clamp(80., 608.);
        let list_height = (height - 86.).clamp(ROW_HEIGHT, VISIBLE_ROWS * ROW_HEIGHT);
        let mut rows = div()
            .id("host-results")
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&picker.scroll);
        if picker.hits.is_empty() {
            rows = rows.child(
                div()
                    .h(px(70.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_color(rgb(0xa6aaa3))
                    .child("没有匹配的主机"),
            );
        }
        for (index, hit) in picker.hits.iter().enumerate() {
            let entry = &picker.entries[hit.index];
            let local = matches!(entry.op, Op::Local(_));
            let via = !local && !entry.route.is_empty();
            let selected = self.menu_keyboard.is_some() && self.selected == index;
            let op = entry.op.clone();
            let ranges = |detail| {
                if hit.detail == detail {
                    hit.ranges.as_slice()
                } else {
                    &[]
                }
            };
            rows = rows.child(
                div()
                    .id(("host-result", hit.index))
                    .relative()
                    .flex()
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(12.))
                    .px(px(16.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(rgb(0x424541)).child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(13.5))
                                .w(px(3.))
                                .h(px(21.))
                                .rounded(px(2.))
                                .bg(rgb(0xf4c28b)),
                        )
                    })
                    .when(self.menu_keyboard.is_none(), |d| {
                        d.hover(|d| d.bg(rgb(0x393b3a)))
                    })
                    .on_click(cx.listener(move |s, _, w, cx| s.perform(op.clone(), w, cx)))
                    .child(icon(
                        if local { "local" } else { "server" },
                        19.,
                        if local { 0x91bfee } else { 0xb0b6b1 },
                    ))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.))
                            .when(width >= 465., |d| d.w(px(width * 0.24)).flex_shrink_0())
                            .when(width < 465., |d| d.flex_1())
                            .when(!local, |d| d.font_family(config::FONT))
                            .text_color(rgb(if selected { 0xffffff } else { 0xe8e9e5 }))
                            .child(label(&entry.name, ranges(false))),
                    )
                    .when(width >= 465., |d| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(config::FONT)
                                .text_size(px(13.5))
                                .text_color(rgb(if selected { 0xd0d3cb } else { 0xb5b8b2 }))
                                .child(label(&entry.detail, ranges(true))),
                        )
                    })
                    .when(width >= 260., |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .max_w(px(116.))
                                .gap(px(7.))
                                .text_size(px(13.))
                                .text_color(rgb(if via { 0xa4c2bb } else { 0xb8bcb5 }))
                                .when(via, |d| d.child(icon("via", 16., 0xa4c2bb)))
                                .when(via || local, |d| d.font_family(config::FONT))
                                .child(div().truncate().child(if entry.route.is_empty() {
                                    "直连".to_string()
                                } else {
                                    entry.route.clone()
                                })),
                        )
                    }),
            );
        }
        div()
            .id("new-tab-picker")
            .occlude()
            .w(px(width))
            .flex()
            .flex_col()
            .rounded(px(13.))
            .bg(rgb(0x2d2e2d))
            .border_1()
            .border_color(rgb(0x5b5d59))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(58.))
                    .px(px(19.))
                    .gap(px(13.))
                    .border_b_1()
                    .border_color(rgb(0x464845))
                    .child(icon("search", 21., 0xc0c4bd))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(picker.field.clone()),
                    )
                    .when(width >= 240., |d| {
                        d.child(
                            div()
                                .font_family(config::FONT)
                                .text_size(px(13.))
                                .text_color(rgb(0xaaada6))
                                .child(format!("{} / {}", picker.hits.len(), picker.entries.len())),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .h(px(list_height + 16.))
                    .p(px(8.))
                    .when(!self.message.is_empty(), |d| {
                        d.child(
                            div()
                                .px(px(8.))
                                .pb(px(8.))
                                .text_color(rgb(0xf2b483))
                                .child(self.message.clone()),
                        )
                    })
                    .child(rows)
                    .child(picker.scrollbar(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, Op, PathBuf, Settings, entries, matches};

    fn rows() -> Vec<Entry> {
        let mut cfg = Settings::default();
        cfg.servers = serde_json::from_str(
            r#"[
            {"id":"a","name":"bastion","host":"gateway.test","user":"admin","port":2200},
            {"id":"b","name":"helsinki","host":"db.test","user":"dev","jump":"a"},
            {"id":"c","name":"开发机","host":"desk.test","user":"test"}
        ]"#,
        )
        .unwrap();
        entries(&cfg, Some("/work".into()))
    }

    #[test]
    fn empty_filter_keeps_local_cwd_then_saved_order_and_route() {
        let rows = rows();
        let order: Vec<_> = matches(&rows, " ").iter().map(|h| h.index).collect();
        assert_eq!(order, [0, 1, 2, 3]);
        assert!(matches!(&rows[0].op, Op::Local(Some(cwd)) if cwd == &PathBuf::from("/work")));
        assert_eq!(rows[2].route, "bastion");
        assert!(matches!(&rows[2].op, Op::Connect(id) if id == "b"));
    }

    #[test]
    fn fuzzy_search_ranks_exact_names_and_highlights_utf8_boundaries() {
        let mut rows = rows();
        let hit = &matches(&rows, " hSk ")[0];
        assert_eq!(hit.index, 2);
        assert_eq!(hit.ranges, [0..1, 3..4, 6..7]);
        let hit = &matches(&rows, "开机")[0];
        assert_eq!(hit.index, 3);
        assert_eq!(hit.ranges, [0..3, 6..9]);
        rows[3].name = "hsk".into();
        assert_eq!(matches(&rows, "HSK")[0].index, 3);
    }

    #[test]
    fn searches_user_host_and_port_without_selecting_a_nonmatch() {
        let rows = rows();
        let hits = matches(&rows, "admin@gtw:2200");
        assert_eq!(hits.len(), 1);
        assert!(hits[0].detail);
        assert_eq!(hits[0].index, 1);
        assert!(matches(&rows, "not-in-the-list").is_empty());
    }
}
