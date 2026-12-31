//! Host groups are a view over the workspace. Each row owns a whole tab,
//! including its existing split tree, even when the active pane changes.
mod interaction;
use super::*;
use crate::app::motion::{TabTint, Tween};
use crate::app::{icons::icon, tab_drop::SideRow};
pub(super) use interaction::{RightDrag, dragged};
use std::collections::HashSet;
use std::time::Instant;

pub(super) const BACKGROUND: u32 = 0x222222;
pub(super) const DIVIDER: u32 = 0x414143;
const ROW: f32 = 34.;
const HEADER: f32 = 32.;
const FOOTER: f32 = 43.;
const MARGIN: f32 = 8.;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::app) enum Host {
    Custom(Option<String>),
    Ungrouped,
    Local,
    Profile(String),
    Remote(String, String, u16),
    Mux(String),
}

impl Host {
    pub(super) fn named(&self, show_hosts: bool) -> bool {
        match self {
            Self::Custom(name) => name.is_some(),
            Self::Ungrouped => false,
            _ => show_hosts,
        }
    }
}

impl Pane {
    pub(super) fn group_name(&self) -> String {
        if let Some(link) = self.ssh_link() {
            return link.label.clone();
        }
        if self.is_local() {
            "本机".into()
        } else {
            self.label.clone()
        }
    }
    fn host_group(&self, settings: &Settings) -> Host {
        if let Some(link) = self.ssh_link() {
            return Host::Mux(link.label.clone());
        }
        match &self.target {
            Target::Local { .. } => Host::Local,
            Target::Mux { .. } => unreachable!("mux always has a link"),
            Target::Ssh { host, .. } => {
                if let Some(id) = &self.profile
                    && settings
                        .profile(id)
                        .is_some_and(|p| settings.matches_target(p, &self.target))
                {
                    return Host::Profile(id.clone());
                }
                Host::Remote(host.user.clone(), host.host.clone(), host.port)
            }
        }
    }
}

pub(super) struct Group {
    pub(super) host: Host,
    pub(super) name: String,
    pub(super) tabs: Vec<usize>,
    dot: Option<u32>,
    top: f32,
}

#[derive(Default)]
pub(in crate::app) struct Sidebar {
    folded: HashSet<Host>,
    order: Vec<Host>,
    aliases: HashMap<Host, String>,
    positions: HashMap<Host, (Tween, Tween)>,
    tints: HashMap<usize, TabTint>,
    hits: Vec<(Host, f32, f32)>,
    origin: Point<Pixels>,
    width: f32,
    selected: Option<(usize, Host)>,
    scroll: f32,
    viewport: f32,
}

impl Sidebar {
    pub(super) fn reset_selection(&mut self) {
        self.selected = None;
        self.positions.clear();
        self.tints.clear();
        self.hits.clear();
    }

    pub(super) fn toggle_fold(&mut self, host: &Host) {
        if !self.folded.remove(host) {
            self.folded.insert(host.clone());
        }
    }

    pub(super) fn is_folded(&self, host: &Host) -> bool {
        self.folded.contains(host)
    }

    // Clicking a heading may fold the active tab. A subsequent tab switch
    // (including keyboard shortcuts) reveals the new selection.
    pub(super) fn reveal(&mut self, key: usize, host: &Host) -> bool {
        if self
            .selected
            .as_ref()
            .is_some_and(|(k, h)| *k == key && h == host)
        {
            return false;
        }
        self.folded.remove(host);
        self.selected = Some((key, host.clone()));
        true
    }

    fn layout(&mut self, groups: &mut [Group], active: usize, key: usize, viewport: f32) {
        self.positions
            .retain(|h, _| groups.iter().any(|g| &g.host == h));
        let mut top = MARGIN;
        for group in groups {
            group.top = top;
            top += HEADER;
            if let Some(i) = group.tabs.iter().position(|&idx| idx == active) {
                let changed = self.reveal(key, &group.host);
                if changed || viewport != self.viewport {
                    let row = top + i as f32 * ROW;
                    let start = if i == 0 && viewport >= HEADER + ROW {
                        group.top
                    } else {
                        row
                    };
                    self.scroll = self.scroll.min(start).max(row + ROW - viewport);
                }
            }
            if !self.folded.contains(&group.host) {
                top += group.tabs.len() as f32 * ROW;
            }
            top += 10.;
        }
        self.viewport = viewport;
        self.scroll = self.scroll.clamp(0., (top - viewport).max(0.));
    }
}

// Keep the divider *inside* the final cell. Measuring from mouse-down avoids
// accumulating rounding error as the pointer crosses fractional-DPI pixels.
#[derive(Clone, Copy)]
pub struct Resize {
    pub(super) initial: u16,
    pub(super) cols: u16,
    max: u16,
    cell: f32,
    at: f32,
}
impl Resize {
    fn new(preferred: u16, cell: f32, available: f32) -> Self {
        let max = (available / (2. * cell)).floor().clamp(1., 64.) as u16;
        let initial = preferred.min(max);
        Self {
            initial,
            cols: initial,
            max,
            cell,
            at: 0.,
        }
    }
    pub(super) fn adjust(&mut self, x: f32) -> bool {
        if self.max < 12 {
            return false;
        }
        let next = (self.initial as f32 + ((x - self.at) / self.cell).round())
            .clamp(12., self.max as f32) as u16;
        let changed = self.cols != next;
        self.cols = next;
        changed
    }
}

// Only match fixed, built-in assets. Remote titles never become resource paths.
fn command_icon(value: &str) -> Option<(&'static str, u32)> {
    let command = value
        .split_whitespace()
        .next()?
        .rsplit('/')
        .next()?
        .trim_start_matches('-');
    Some(match command.to_ascii_lowercase().as_str() {
        "vim" | "nvim" | "neovim" | "vi" => ("nvim", 0x85bd71),
        "codex" | "codex-cli" => ("codex", 0xb3c7ec),
        "claude" | "gemini" | "aider" => ("spark", 0xe7a982),
        "cargo" | "make" | "cmake" | "ninja" | "gradle" | "gradlew" | "build" | "nix" | "npm"
        | "pnpm" | "yarn" => ("build", 0xefb981),
        "htop" | "top" | "btop" | "nvtop" | "btm" => ("chart", 0xa1c88b),
        "git" | "lazygit" | "tig" => ("git", 0xe68b68),
        "ssh" | "mosh" | "sftp" => ("server", 0xa6bbdc),
        "dotfiles" | ".dotfiles" | "yazi" | "ranger" | "lf" | "nnn" => ("folder", 0xebc582),
        "python" | "python3" | "lua" | "node" | "rustc" | "go" => ("code", 0x8bcbd5),
        _ => return None,
    })
}
fn program_icon(app: Option<&str>, title: &str) -> (&'static str, u32) {
    let title = tabs::native_title(title);
    if let Some(icon) = app.and_then(command_icon).or_else(|| command_icon(title)) {
        return icon;
    }
    if title.starts_with('/') || title.starts_with("~/") {
        return ("folder", 0xebc582);
    }
    ("shell", 0xdddcd5)
}

fn compact_directory(directory: &str, home: Option<&str>, title: &str) -> Option<String> {
    if directory.is_empty() || title.contains(directory) {
        return None;
    }
    let path = match home
        .filter(|s| !s.is_empty())
        .and_then(|s| directory.strip_prefix(s))
    {
        Some(tail) if tail.is_empty() || tail.starts_with('/') => format!("~{tail}"),
        _ => directory.to_owned(),
    };
    (!title.contains(&path)).then_some(path)
}

impl Pane {
    pub(super) fn tab_directory(&self, title: &str) -> Option<String> {
        let path = self.reported_directory();
        if path.is_empty() {
            return None;
        }
        let home = match &self.target {
            Target::Local { .. } if self.ssh_link().is_none() => std::env::var("HOME").ok(),
            Target::Ssh { host, .. } if !host.user.is_empty() => {
                if host.user == "root" {
                    Some("/root".into())
                } else if path.starts_with("/Users/") {
                    Some(format!("/Users/{}", host.user))
                } else {
                    Some(format!("/home/{}", host.user))
                }
            }
            _ => None,
        };
        compact_directory(path, home.as_deref(), title)
    }
}

impl Desktop {
    // The row and the title above the terminal use the same pane metadata.
    pub(super) fn side_label(&self, i: usize, w: &Window, width: f32, fg: u32, cx: &App) -> Div {
        let tab = &self.tabs[i];
        let pane = tab.active.read(cx);
        let label = self.tab_label(i, cx);
        let em = self.settings.tab_font_size;
        let (symbol, tint) = if pane.exit.is_some() {
            ("close", 0xfe6142)
        } else {
            program_icon(
                pane.programs().root().map(|v| v.app.as_str()),
                &pane.title(),
            )
        };
        let directory = if tab.custom_title.is_none() && !pane.previewing() {
            pane.tab_directory(&label.title)
        } else {
            None
        };
        let title = tabs::tab_title(
            w,
            label.title,
            (width - 24.).max(0.),
            em,
            fg,
            directory.map(|path| (path, 0xa69b87)),
        );
        div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .gap(px(6.))
            .text_size(px(em))
            .text_color(rgb(fg))
            .child(if symbol == "nvim" {
                img(ImageSource::Resource(Resource::Embedded("nvim.svg".into())))
                    .size(px(17.))
                    .flex_shrink_0()
                    .into_any_element()
            } else {
                icon(symbol, 17., tint).flex_shrink_0().into_any_element()
            })
            .child(title.flex_shrink_0())
    }
    pub(super) fn host_groups(&self, cx: &App) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        let mut indices = HashMap::new();
        let preview = match &self.drag {
            Some(Drag::Tab {
                key,
                group: None,
                target,
                ..
            }) => self.horizontal_drag_target(*key, *target),
            _ => None,
        };
        for (i, tab) in self.tabs.iter().enumerate() {
            let pane = tab.active.read(cx);
            let host = if self.settings.tabs.custom_tab_groups {
                let name = if i == self.tab {
                    preview.unwrap_or(&tab.sidebar_group).as_ref()
                } else {
                    tab.sidebar_group.as_ref()
                };
                Host::Custom(name.cloned())
            } else if tab.skip_host_group {
                Host::Ungrouped
            } else {
                pane.host_group(&self.settings)
            };
            let idx = *indices.entry(host.clone()).or_insert_with(|| {
                groups.push(Group {
                    name: match &host {
                        Host::Custom(Some(name)) => name.clone(),
                        Host::Custom(None) | Host::Ungrouped => "未分组".into(),
                        _ => pane.group_name(),
                    },
                    host,
                    tabs: Vec::new(),
                    dot: None,
                    top: 0.,
                });
                groups.len() - 1
            });
            let group = &mut groups[idx];
            group.tabs.push(i);
            if pane.id.is_some() && pane.exit.is_none() {
                group.dot = Some(if pane.is_local() {
                    sessions::LOCAL_DOT
                } else {
                    sessions::REMOTE_DOT
                });
            }
        }
        for g in &mut groups {
            if let Some(name) = self.sidebar.aliases.get(&g.host) {
                g.name.clone_from(name);
            }
        }
        groups
    }

    pub(in crate::app) fn in_named_group(&self, cx: &App) -> bool {
        let groups = self.host_groups(cx);
        let show_hosts = self.settings.tabs.vertical_tabs || groups.len() > 1;
        groups
            .iter()
            .any(|g| g.host.named(show_hosts) && g.tabs.contains(&self.tab))
    }

    // The sidebar header and tab menu share connection and group policy.
    // Only the insertion position differs. Never clone a live PTY.
    pub(in crate::app) fn group_add(
        &mut self,
        index: usize,
        at: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(tab) = self.tabs.get(index) else {
            return Ok(());
        };
        let view = tab.active.clone();
        let pane = view.read(cx);
        let next = match pane.host_group(&self.settings) {
            Host::Local => self.create_local(pane.cwd(), self.local_relay(), None, w, cx),
            Host::Profile(id) => {
                let profile = self
                    .settings
                    .profile(&id)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("配置不存在"))?;
                self.create_profile_view(&profile, None, w, cx)?
            }
            Host::Mux(_) => self
                .ssh_split_view(&view, w, cx)?
                .ok_or_else(|| anyhow::anyhow!("SSH 连接已断开"))?,
            Host::Remote(..) => {
                self.popup(Layer::GroupServers(tab.key), w, cx);
                return Ok(());
            }
            Host::Custom(_) | Host::Ungrouped => unreachable!(),
        };
        self.insert_group_tab(index, at, next, w, cx);
        Ok(())
    }

    pub(in crate::app) fn insert_group_tab(
        &mut self,
        source: usize,
        at: usize,
        next: View,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut tab = Tab::new(next);
        if self.settings.tabs.custom_tab_groups {
            tab.sidebar_group
                .clone_from(&self.tabs[source].sidebar_group);
        }
        self.tabs.insert(at, tab);
        self.switch(at, w, cx);
    }

    fn header(&self, group: &Group, scroll: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let compact = self.sidebar.width < 148.;
        let first = group.tabs[0];
        let source = if group.tabs.contains(&self.tab) {
            self.tab
        } else {
            first
        };
        let host = group.host.clone();
        let collapsed = self.sidebar.folded.contains(&host);
        let drag_host = host.clone();
        div()
            .id(("host", first))
            .group("group-heading")
            .absolute()
            .top(px(group.top - scroll))
            .left(px(MARGIN))
            .right(px(MARGIN))
            .h(px(HEADER))
            .rounded(px(6.))
            .flex()
            .items_center()
            .pl(px(3.))
            .gap(px(if compact { 4. } else { 7. }))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(0x2d2d2d)))
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    s.drag = Some(Drag::Right(RightDrag::group(drag_host.clone(), e.position)));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |s, _, _, cx| {
                s.sidebar.toggle_fold(&host);
                cx.notify()
            }))
            .child(icon(if collapsed { "right" } else { "down" }, 13., 0xb9ac93).flex_shrink_0())
            .when_some(group.dot, |d, c| {
                d.child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(rgb(c)))
            })
            .child(
                div()
                    .truncate()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xb2a68f))
                    .child(group.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(rgb(0x908570))
                    .when(!compact, |d| d.child(group.tabs.len().to_string())),
            )
            .child(
                div()
                    .id(("host-add", first))
                    .opacity(0.)
                    .group_hover("group-heading", |d| d.opacity(1.))
                    .size(px(if compact { 19. } else { 24. }))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .hover(|d| d.bg(rgb(0x525352)))
                    .child(icon("plus", 17., 0xd7c7a5))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        if let Err(err) = s.group_add(source, s.tabs.len(), w, cx) {
                            s.popup(Layer::Servers(25), w, cx);
                            s.message = err.to_string();
                        }
                    })),
            )
    }

    fn side_tab(
        &mut self,
        now: Instant,
        i: usize,
        top: f32,
        width: f32,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let tab = &self.tabs[i];
        let key = tab.key;
        let active = i == self.tab;
        let p = tab.active.read(cx);
        let program = p.programs().root();
        let progress = program
            .and_then(|v| v.progress)
            .filter(|v| (0..=100).contains(v));
        let split = matches!(tab.root, Node::Split { .. });
        let tint = self
            .sidebar
            .tints
            .entry(key)
            .or_insert_with(|| TabTint::new(active, now));
        tint.update(active, self.motion.hover == Some(key), now, false);
        if tint.running(now) {
            w.request_animation_frame();
        }
        let bg = tint.color(now, BACKGROUND, 0x383734, 0x50504f, 0x595956);
        let rim = tint.color(now, BACKGROUND, 0x403f3b, 0x6c6b68, 0x78766f);
        let fg = tint.color(now, 0xd6c8aa, 0xf5e8ca, 0xf4e3bc, 0xffefcb);
        let close = tint.close_opacity(now);
        let working = program.is_some_and(|v| v.state == "working");
        let room = (width - 64. - if split { 20. } else { 0. }).max(0.);
        let title = self.side_label(i, w, room, fg, cx);
        let chip = div()
            .id(("side-tab", key))
            .absolute()
            .top(px(top))
            .left(px(MARGIN))
            .right(px(MARGIN))
            .h(px(ROW - 2.))
            .rounded_full()
            .border(px(1. / w.scale_factor()))
            .border_color(rgb(rim))
            .flex()
            .items_center()
            .pl(px(9.))
            .pr(px(6.))
            .gap(px(6.))
            .overflow_hidden()
            .bg(rgb(bg))
            .child(title.flex_1())
            .when(split, |d| {
                d.child(icon("split", 14., 0xbfc4c1).flex_shrink_0())
            })
            .when_some(progress, |d, pct| {
                d.child(
                    div()
                        .absolute()
                        .left(px(32.))
                        .bottom(px(3.))
                        .w(px((room - 24.).max(0.) * pct as f32 / 100.))
                        .h(px(2.))
                        .rounded_full()
                        .bg(rgb(0xe6ac78)),
                )
            })
            .child(
                div()
                    .id(("side-close", key))
                    .size(px(20.))
                    .flex_shrink_0()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgba(0xffffff32)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.close_tab(i, w, cx)
                    }))
                    .when(close < 1. && (progress.is_some() || working), |d| {
                        let status = div().opacity(1. - close);
                        d.child(if let Some(pct) = progress {
                            status
                                .text_size(px(10.))
                                .text_color(rgb(0xefb981))
                                .child(format!("{pct}%"))
                        } else {
                            status.size(px(7.)).rounded_full().bg(rgb(0x94bcee))
                        })
                    })
                    .when(close > 0., |d| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(close)
                                .child(icon("close", 12., 0xd7c9ac)),
                        )
                    }),
            );
        Self::tab_events(chip, i, key, 0., cx)
    }

    pub(super) fn vertical_sidebar(
        &mut self,
        available: f32,
        height: f32,
        inset: f32,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> (Stateful<Div>, f32) {
        let (_, cell, _) = terminal::geometry::cell_metrics(self.pt, w.scale_factor());
        let insets = self.settings.window_insets();
        let resize = Resize::new(
            self.settings.tabs.sidebar_columns,
            cell,
            available - insets.left - insets.right,
        );
        let dragging = if let Some(Drag::Sidebar(d)) = &self.drag {
            Some(d.cols)
        } else {
            None
        };
        let cols = dragging.unwrap_or(resize.initial).min(resize.max);
        let width = cols as f32 * cell;
        let viewport = (height - FOOTER).max(0.);
        let mut groups = self.host_groups(cx);
        self.sidebar
            .order_groups(&mut groups, self.settings.tabs.custom_tab_groups);
        self.sidebar
            .layout(&mut groups, self.tab, self.tabs[self.tab].key, viewport);
        self.sidebar.origin = point(px(inset), px(inset + BAR_HEIGHT));
        self.sidebar.width = width;
        self.sidebar.hits.clear();
        let now = Instant::now();
        let scroll = self.sidebar.scroll;
        let mut list = div()
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden();
        let mut rows = Vec::new();
        for (idx, group) in groups.iter_mut().enumerate() {
            let open = !self.sidebar.folded.contains(&group.host);
            let reveal = if open { 1. } else { 0. };
            let (slide, fold) = self
                .sidebar
                .positions
                .entry(group.host.clone())
                .or_insert_with(|| (Tween::new(group.top, now), Tween::new(reveal, now)));
            group.top = slide.update(group.top, now, false);
            let fraction = fold.update(reveal, now, false);
            if slide.running(now) || fold.running(now) {
                w.request_animation_frame();
            }
            let y = group.top - scroll;
            let body_height = group.tabs.len() as f32 * ROW * fraction;
            self.sidebar
                .hits
                .push((group.host.clone(), y, y + HEADER + body_height));
            if y + HEADER > 0. && y < viewport {
                list = list.child(self.header(group, scroll, cx));
            }
            if body_height > 0. && y + HEADER < viewport && y + HEADER + body_height > 0. {
                let mut body = div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(y + HEADER))
                    .h(px(body_height))
                    .overflow_hidden()
                    .opacity(fraction);
                for (n, &index) in group.tabs.iter().enumerate() {
                    let offset = n as f32 * ROW;
                    let top = y + HEADER + offset;
                    if offset >= body_height || top >= viewport {
                        break;
                    }
                    if top + ROW > 0. {
                        if open {
                            rows.push(SideRow {
                                top,
                                index,
                                group: idx,
                            });
                        }
                        body = body.child(self.side_tab(now, index, offset, width, w, cx));
                    }
                }
                list = list.child(body);
            }
        }
        // Only keep animation state for visible rows.
        self.sidebar
            .tints
            .retain(|key, _| rows.iter().any(|r| self.tabs[r.index].key == *key));
        if let Some(marker) =
            self.sidebar
                .marker(self.drag.as_ref(), w.mouse_position(), &self.tabs)
        {
            list = list.child(marker);
        }
        self.rail.vertical(inset, width, height, ROW, rows);
        let footer = div()
            .flex()
            .items_center()
            .h(px(FOOTER))
            .px(px(12.))
            .flex_shrink_0()
            .child(
                div()
                    .id("side-recover")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .h_full()
                    .gap(px(9.))
                    .pl(px(7.))
                    .cursor_pointer()
                    .hover(|d| d.text_color(rgb(0xffffff)))
                    .child(icon("recover", 17., 0xc2b292).flex_shrink_0())
                    .when(width >= 148., |d| {
                        d.child(div().whitespace_nowrap().child("恢复会话"))
                    })
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.refresh_sessions(cx);
                        s.popup(Layer::Sessions, w, cx)
                    })),
            )
            .child(
                div()
                    .id("tab-grouping")
                    .size(px(26.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(0x515352)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        "layers",
                        17.,
                        if self.settings.tabs.custom_tab_groups {
                            0xebcb9e
                        } else {
                            0xc2b292
                        },
                    ))
                    .on_click(cx.listener(|s, _, w, cx| s.popup(Layer::Grouping, w, cx))),
            );
        let side = div()
            .id("sidebar")
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .relative()
            .overflow_hidden()
            .bg(rgb(BACKGROUND))
            .border_r_1()
            .border_color(rgb(DIVIDER))
            .text_size(px(13.))
            .line_height(px(20.))
            .text_color(rgb(0xc2b292))
            .on_scroll_wheel(cx.listener(|s, e: &ScrollWheelEvent, _, cx| {
                s.sidebar.scroll -= f32::from(e.delta.pixel_delta(px(ROW)).y);
                cx.stop_propagation();
                cx.notify()
            }))
            .child(list)
            .child(footer)
            .when(dragging.is_some(), |d| {
                d.child(
                    div()
                        .absolute()
                        .right(px(6.))
                        .bottom(px(FOOTER + 4.))
                        .rounded(px(4.))
                        .px_2()
                        .bg(rgb(0x515352))
                        .text_color(rgb(0xffffff))
                        .child(format!("{cols} 列")),
                )
            })
            .child(
                div()
                    .id("sidebar-grip")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(5.))
                    .occlude()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .hover(|d| d.bg(rgba(0x98bcdc66)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                            s.drag = Some(Drag::Sidebar(Resize {
                                at: f32::from(e.position.x),
                                ..resize
                            }));
                            cx.stop_propagation();
                            cx.notify()
                        }),
                    ),
            );
        (side, width)
    }
}

#[cfg(test)]
mod tests {
    use super::{Group, HEADER, Host, MARGIN, ROW, Resize, Sidebar, program_icon};
    #[test]
    fn directories_keep_home_boundaries_and_avoid_duplicate_labels() {
        let home = Some("/home/fox");
        let path = |dir, title| super::compact_directory(dir, home, title);
        assert_eq!(path("/home/fox", "zsh").as_deref(), Some("~"));
        assert_eq!(path("/home/fox/项目", "nvim").as_deref(), Some("~/项目"));
        assert_eq!(path("/home/foxy", "zsh").as_deref(), Some("/home/foxy"));
        assert_eq!(path("/home/fox/work", "vim ~/work"), None);
        assert_eq!(path("", "zsh"), None);
    }

    #[test]
    fn snaps_in_whole_columns_without_drift() {
        for cell in [9., 17. / (5. / 3.), 7.5] {
            let mut r = Resize::new(22, cell, 1200.);
            r.at = 123.;
            assert!(!r.adjust(r.at + 0.49 * cell));
            assert!(r.adjust(r.at + 0.51 * cell));
            assert_eq!(r.cols, 23);
            assert!(r.adjust(r.at - 2.6 * cell));
            assert_eq!(r.cols, 19);
            assert!(r.adjust(r.at));
            assert_eq!(r.cols, 22);
            r.adjust(-4000.);
            assert_eq!(r.cols, 12);
            r.adjust(4000.);
            assert_eq!(r.cols, r.max);
        }
        let mut r = Resize::new(22, 10., 180.);
        assert_eq!(r.cols, 9);
        assert!(!r.adjust(130.));
    }
    #[test]
    fn program_metadata_and_dynamic_titles() {
        for (app, title, name) in [
            (Some("nvim"), "project", "nvim"),
            (Some("zsh"), "⠇ Codex · pico", "codex"),
            (None, "⠋Codex", "codex"),
            (None, "/usr/bin/htop", "chart"),
            (None, "git status", "git"),
            (None, "cargo build", "build"),
            (None, "~/.dotfiles", "folder"),
            (None, "zsh", "shell"),
            (None, "notcodex", "shell"),
        ] {
            assert_eq!(program_icon(app, title).0, name);
        }
    }
    #[test]
    fn clicking_group_can_fold_active_but_switching_reveals_new_tab() {
        let mut state = Sidebar::default();
        let mut groups = [Group {
            host: Host::Local,
            name: String::new(),
            tabs: (0..10).collect(),
            dot: None,
            top: 0.,
        }];
        state.layout(&mut groups, 0, 1, 100.);
        state.folded.insert(Host::Local);
        state.layout(&mut groups, 0, 1, 100.);
        assert!(state.folded.contains(&Host::Local));
        state.layout(&mut groups, 9, 10, 100.);
        assert!(state.folded.is_empty());
        assert_eq!(state.scroll, MARGIN + HEADER + ROW * 10. - 100.);
    }
}
