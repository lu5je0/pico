//! Mouse reporting and local selections share the same coordinate mapping.
use super::geometry::mouse_coord;
use super::*;

// Only a press handled by this pane may publish a selection or paste on release.
#[derive(Default, PartialEq, Eq)]
pub(super) enum Press {
    #[default]
    Idle,
    Drag,
    WordOrLine,
    Middle,
}

#[derive(Default)]
pub(super) enum Pointer {
    #[default]
    Outside,
    Visible,
    Waiting {
        deadline: Instant,
        _timer: Task<()>,
    },
    Hidden,
}

impl Pane {
    pub(crate) fn set_mouse_hide_wait(&mut self, seconds: f64) {
        if self.mouse_hide_wait != seconds {
            self.mouse_hide_wait = seconds;
            self.pointer = Pointer::Outside;
        }
    }

    pub(super) fn pointer_on_input(&mut self, cx: &mut Context<Self>) {
        if self.mouse_hide_wait < 0. && matches!(self.pointer, Pointer::Visible) {
            self.pointer = Pointer::Hidden;
            cx.notify();
        }
    }

    // Only pointer activity extends the deadline. Reuse the same sleeping task
    // throughout a burst of motion, and cancel it when the pointer leaves.
    fn pointer_activity(&mut self, cx: &mut Context<Self>) {
        if matches!(self.pointer, Pointer::Hidden) {
            cx.notify();
        }
        if self.mouse_hide_wait <= 0. {
            self.pointer = Pointer::Visible;
            return;
        }
        let wait = Duration::from_secs_f64(self.mouse_hide_wait);
        let next = Instant::now() + wait;
        if let Pointer::Waiting { deadline, .. } = &mut self.pointer {
            *deadline = next;
            return;
        }
        let timer = cx.spawn(async move |this, cx| {
            let mut delay = wait;
            loop {
                Timer::after(delay).await;
                let next = this.update(cx, |p, cx| {
                    let Pointer::Waiting { deadline, .. } = p.pointer else {
                        return None;
                    };
                    if let Some(left) = deadline.checked_duration_since(Instant::now()) {
                        return Some(left);
                    }
                    p.pointer = Pointer::Hidden;
                    cx.notify();
                    None
                });
                let Ok(Some(left)) = next else { break };
                delay = left;
            }
        });
        self.pointer = Pointer::Waiting {
            deadline: next,
            _timer: timer,
        };
    }

    pub(super) fn pointer_hover(&mut self, over: bool, cx: &mut Context<Self>) {
        if !over {
            self.pointer = Pointer::Outside;
        } else if matches!(self.pointer, Pointer::Outside) {
            self.pointer_activity(cx);
        }
    }
}

pub(super) struct Wheel {
    speed: f32,
    lines: f32,
    pixels: f32,
}

impl Default for Wheel {
    fn default() -> Self {
        Self {
            speed: 1.,
            lines: 0.,
            pixels: 0.,
        }
    }
}

impl Wheel {
    fn steps(&mut self, delta: ScrollDelta, height: f32, reporting: bool) -> i32 {
        let (pending, amount) = match delta {
            ScrollDelta::Pixels(p) => (&mut self.pixels, f32::from(p.y) / height),
            ScrollDelta::Lines(d) => {
                if d.y == 0. {
                    return 0;
                }
                // GPUI expands each wheel detent into several scrollback lines.
                // Mouse-reporting apps receive one button press before scaling.
                let ticks = if reporting { d.y.signum() } else { d.y };
                (&mut self.lines, ticks * self.speed)
            }
        };
        *pending += amount;
        let steps = pending.trunc();
        *pending -= steps;
        steps as i32
    }
}

impl Pane {
    pub(crate) fn alternate_screen(&self) -> bool {
        self.vt.mode(1049) || self.vt.mode(1047) || self.vt.mode(47)
    }

    fn link_cell(&self, pt: Point<Pixels>) -> Option<usize> {
        if self.copying() || !self.bounds.contains(&pt) || self.tracks_mouse() {
            return None;
        }
        Some(self.index(pt))
    }
    fn link_at(&self, pt: Point<Pixels>) -> Option<links::WebLink> {
        self.frame.as_ref()?.web_link(self.link_cell(pt)?)
    }
    pub(super) fn hover_cell(&self, pt: Point<Pixels>, shift: bool) -> Option<usize> {
        if shift || (self.mouse_press == Press::Drag && self.link_press.is_none()) {
            return None;
        }
        self.link_cell(pt)
    }
    pub(super) fn update_link_hover(&self, pt: Point<Pixels>, shift: bool, cx: &mut Context<Self>) {
        let cell = self.hover_cell(pt, shift);
        let changed = match &self.link_hover {
            Some(range) => !cell.is_some_and(|i| range.contains(&i)),
            None => cell
                .and_then(|i| self.frame.as_ref()?.web_link(i))
                .is_some(),
        };
        if changed {
            cx.notify();
        }
    }
    fn index(&self, pt: Point<Pixels>) -> usize {
        let x = (f32::from(pt.x - self.bounds.left()) / self.cell.0)
            .floor()
            .clamp(0., self.canvas_size().0 as f32 - 1.) as usize;
        let y = (f32::from(pt.y - self.bounds.top()) / self.cell.1)
            .floor()
            .clamp(0., self.canvas_size().1 as f32 - 1.) as usize;
        y * self.canvas_size().0 as usize + x
    }
    pub(crate) fn tracks_mouse(&self) -> bool {
        !self.copying() && (self.vt.mode(1000) || self.vt.mode(1002) || self.vt.mode(1003))
    }
    fn report(&self, pt: Point<Pixels>, button: u8, up: bool, mods: Modifiers) -> bool {
        if !self.tracks_mouse() {
            return false;
        }
        let (cols, rows) = self.canvas_size();
        let pixels = self.vt.mode(1016);
        // Coordinates are relative to the PTY surface, excluding all chrome,
        // padding and shadow. SGR 1016 is one-based in physical pixels.
        let x = mouse_coord(
            (pt.x - self.bounds.left()).into(),
            self.cell.0,
            cols,
            if pixels { self.grid.2 } else { 1 },
        );
        let y = mouse_coord(
            (pt.y - self.bounds.top()).into(),
            self.cell.1,
            rows,
            if pixels { self.grid.3 } else { 1 },
        );
        let flags = 8 * u8::from(mods.alt) + 16 * u8::from(mods.control);
        if pixels || self.vt.mode(1006) {
            let end = if up { 'm' } else { 'M' };
            self.raw(format!("\x1b[<{};{x};{y}{end}", button + flags).as_bytes());
        } else {
            self.raw(&[
                27,
                91,
                77,
                32 + flags + if up { 3 } else { button },
                (x + 32).min(255) as u8,
                (y + 32).min(255) as u8,
            ]);
        }
        true
    }
    pub(super) fn down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.pointer_activity(cx);
        self.link_press = None;
        self.mouse_press = Press::Idle;
        self.focus.focus(w);
        cx.emit(Notice::Focus);
        if self.copying() {
            return;
        }
        let code = match e.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            _ => 2,
        };
        if !e.modifiers.shift && self.report(e.position, code, false, e.modifiers) {
            if self.grouped {
                cx.emit(Notice::GroupInput);
            }
            self.echo.arm(Instant::now());
            return;
        }
        if e.button == MouseButton::Middle {
            self.mouse_press = Press::Middle;
            return;
        }
        if e.button == MouseButton::Right {
            cx.emit(Notice::Paste(PasteSource::System));
            return;
        }
        let idx = self.index(e.position);
        if e.click_count == 1 && !e.modifiers.shift {
            self.link_press = self.link_at(e.position).map(|link| (e.position, link));
        }
        self.mouse_press = Press::Drag;
        self.selection = Some((idx, idx));
        if e.click_count >= 2 {
            let f = self.frame.get_or_insert_with(|| self.vt.frame());
            let width = f.cols as usize;
            let l = idx / width * width;
            let r = l + width - 1;
            let (mut a, mut b) = (idx, idx);
            if e.click_count == 2 {
                let word = |i: usize| {
                    f.cells
                        .get(i)
                        .is_some_and(|c| !c.text.trim().is_empty() || c.flags & 16 != 0)
                };
                while a > l && word(a - 1) {
                    a -= 1
                }
                while b < r && word(b + 1) {
                    b += 1
                }
            } else {
                a = l;
                b = r
            }
            self.selection = Some((a, b));
            self.mouse_press = Press::WordOrLine;
        }
        cx.notify()
    }
    pub(super) fn moved(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer_activity(cx);
        if self
            .link_press
            .as_ref()
            .is_some_and(|(start, _)| !e.dragging() || moved_far(*start, e.position))
        {
            self.link_press = None;
        }
        self.update_link_hover(e.position, e.modifiers.shift, cx);
        if self.mouse_press == Press::Drag && e.dragging() {
            if let Some((start, _)) = self.selection {
                let end = self.index(e.position);
                if start != end {
                    self.link_press = None;
                }
                self.selection = Some((start, end));
                cx.notify()
            }
        } else if !e.modifiers.shift
            && (!self.previewing() || e.pressed_button.is_some())
            && (self.vt.mode(1003) || e.pressed_button.is_some() && self.vt.mode(1002))
        {
            let motion = match e.pressed_button {
                Some(MouseButton::Left) => 32,
                Some(MouseButton::Middle) => 33,
                Some(MouseButton::Right) => 34,
                _ => 35,
            };
            self.report(e.position, motion, false, e.modifiers);
        }
    }
    pub(super) fn up(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer_activity(cx);
        if self.copying() {
            return;
        }
        match (&self.mouse_press, e.button) {
            (Press::Drag | Press::WordOrLine, MouseButton::Left) => {
                if let Some((start, link)) = self.link_press.take()
                    && !e.modifiers.shift
                    && !moved_far(start, e.position)
                    && self.link_at(e.position).as_ref() == Some(&link)
                {
                    cx.open_url(&link.url);
                }
                self.finish_selection(cx);
            }
            (Press::Middle, MouseButton::Middle) => {
                self.mouse_press = Press::Idle;
                cx.emit(Notice::Paste(if cfg!(target_os = "linux") {
                    PasteSource::Primary
                } else {
                    PasteSource::System
                }));
            }
            _ if !e.modifiers.shift => {
                let code = match e.button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    _ => 2,
                };
                self.report(e.position, code, true, e.modifiers);
            }
            _ => {}
        }
    }

    pub(super) fn finish_selection(&mut self, cx: &mut Context<Self>) {
        match self.mouse_press {
            Press::Drag if self.selection.is_some_and(|(a, b)| a == b) => self.selection = None,
            Press::Drag | Press::WordOrLine => self.copy_mouse_selection(cx),
            _ => return,
        }
        self.link_press = None;
        self.mouse_press = Press::Idle;
        cx.notify()
    }

    pub(super) fn cancel_middle(&mut self) {
        if self.mouse_press == Press::Middle {
            self.mouse_press = Press::Idle;
        }
    }

    pub(super) fn scroll(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer_activity(cx);
        self.link_press = None;
        if self.copying() {
            self.scroll_copy(
                f32::from(e.delta.pixel_delta(px(self.cell.1)).y) / self.cell.1,
                cx,
            );
            return;
        }
        let reporting = self.tracks_mouse();
        if e.modifiers.control && !reporting {
            let d = f32::from(e.delta.pixel_delta(px(self.cell.1)).y);
            if d != 0. {
                cx.emit(Notice::Zoom(d.signum()))
            }
            return;
        }
        match e.delta {
            ScrollDelta::Lines(d) if d.y != 0. => cx.emit(Notice::Wheel(e.clone())),
            ScrollDelta::Lines(_) => {}
            ScrollDelta::Pixels(_) => self.apply_scroll(e, self.wheel.speed, cx),
        }
    }

    pub(crate) fn apply_scroll(
        &mut self,
        e: &ScrollWheelEvent,
        speed: f32,
        cx: &mut Context<Self>,
    ) {
        if self.wheel.speed != speed {
            self.wheel.speed = speed;
            self.wheel.lines = 0.;
        }
        let reporting = self.tracks_mouse() && !e.modifiers.shift;
        let n = self.wheel.steps(e.delta, self.cell.1, reporting);
        if n == 0 {
            return;
        }
        let count = n.unsigned_abs().min(80);
        let btn = if n > 0 { 64 } else { 65 };
        if !e.modifiers.shift && self.report(e.position, btn, false, e.modifiers) {
            if self.grouped {
                cx.emit(Notice::GroupInput);
            }
            self.echo.arm(Instant::now());
            for _ in 1..count {
                self.report(e.position, btn, false, e.modifiers);
            }
        } else if self.alternate_screen() {
            for _ in 0..count {
                self.raw(if n > 0 { b"\x1b[A" } else { b"\x1b[B" })
            }
        } else {
            self.vt.scroll(n);
            self.selection = None;
            self.frame = None;
            cx.notify()
        }
    }
}

fn moved_far(start: Point<Pixels>, end: Point<Pixels>) -> bool {
    (start.x - end.x).abs() > px(4.) || (start.y - end.y).abs() > px(4.)
}

#[cfg(test)]
mod tests {
    use super::{ScrollDelta, Wheel, point, px};

    #[test]
    fn discrete_wheel_scales_after_mouse_reporting_normalization() {
        let mut wheel = Wheel {
            speed: 2.,
            ..Wheel::default()
        };
        let lines = |y| ScrollDelta::Lines(point(0., y));
        assert_eq!(wheel.steps(lines(3.), 20., true), 2);
        assert_eq!(wheel.steps(lines(-3.), 20., true), -2);
        assert_eq!(wheel.steps(lines(0.), 20., true), 0);
        assert_eq!(wheel.steps(lines(3.), 20., false), 6);
        assert_eq!(Wheel::default().steps(lines(3.), 20., true), 1);
    }

    #[test]
    fn fractional_wheel_steps_do_not_mix_with_pixel_scrolling() {
        let mut wheel = Wheel {
            speed: 0.5,
            ..Wheel::default()
        };
        let detent = ScrollDelta::Lines(point(0., 3.));
        let pixels = ScrollDelta::Pixels(point(px(0.), px(10.)));
        assert_eq!(wheel.steps(detent, 20., true), 0);
        assert_eq!(wheel.steps(pixels, 20., true), 0);
        assert_eq!(wheel.steps(detent, 20., true), 1);
        assert_eq!(wheel.steps(pixels, 20., true), 1);
    }
}
