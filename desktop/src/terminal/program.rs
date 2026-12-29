//! OSC 7501 is parsed exclusively by libghostty. One bounded store per VT.
//! Records are display metadata, never authentication or a command source.
use std::{collections::VecDeque, ffi::c_void, panic::AssertUnwindSafe};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Program {
    pub id: String,
    pub app: String,
    pub state: &'static str,
    pub kind: Option<&'static str>,
    pub progress: Option<i8>,
    pub title: String,
    pub message: String,
}

#[derive(Default)]
pub(crate) struct Programs {
    rows: VecDeque<Program>,
    changed: bool,
}

impl Programs {
    pub fn root(&self) -> Option<&Program> {
        self.rows.iter().find(|r| r.id.is_empty())
    }

    pub fn get(&self, id: &str) -> Option<Program> {
        let mut record = self.rows.iter().find(|r| r.id == id)?.clone();
        let mut parent = id;
        while record.app.is_empty() && !parent.is_empty() {
            parent = parent.rsplit_once('/').map_or("", |p| p.0);
            if let Some(row) = self.rows.iter().find(|r| r.id == parent) {
                record.app.clone_from(&row.app);
            }
        }
        Some(record)
    }

    pub(super) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub(super) fn clear(&mut self) {
        self.changed |= self.root().is_some();
        self.rows.clear();
    }

    fn report(&mut self, r: &Report) {
        let id = r.id.as_str();
        if r.state == 5 {
            if id.is_empty() {
                self.clear();
            } else {
                self.rows.retain(|p| {
                    !p.id
                        .strip_prefix(id)
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
                });
            }
            return;
        }
        let Some(&state) = ["idle", "working", "done", "blocked", "error"].get(r.state as usize)
        else {
            return;
        };
        let record = Program {
            id: id.into(),
            app: r.app.as_str().into(),
            state,
            kind: match r.kind {
                1 => Some("permission"),
                2 => Some("question"),
                3 => Some("auth"),
                _ => None,
            },
            progress: (0..=100).contains(&r.progress).then_some(r.progress),
            title: r.title.as_str().into(),
            message: r.message.as_str().into(),
        };
        self.changed |= id.is_empty() && self.root() != Some(&record);
        self.rows.retain(|p| p.id != id);
        if self.rows.len() == 128 {
            self.changed |= self.rows.pop_front().is_some_and(|p| p.id.is_empty());
        }
        self.rows.push_back(record);
    }
}

// Frozen GhosttyTerminalProgramStatus layout from ghostty/vt/terminal.h.
#[repr(C)]
struct Bytes {
    ptr: *const u8,
    len: usize,
}
impl Bytes {
    fn as_str(&self) -> &str {
        // The report strings live only for the synchronous callback.
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(self.ptr, self.len) }).unwrap_or("")
    }
}
#[repr(C)]
struct Report {
    state: i32,
    kind: i32,
    progress: i8,
    id: Bytes,
    app: Bytes,
    title: Bytes,
    message: Bytes,
}
const _: () = assert!(size_of::<Report>() == 80);

#[unsafe(no_mangle)]
unsafe extern "C" fn pico_program_report(ctx: *mut c_void, report: *const Report) {
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        // paw_vt_write borrows Programs exclusively. NULL marks a shell boundary.
        let programs = unsafe { &mut *ctx.cast::<Programs>() };
        match unsafe { report.as_ref() } {
            Some(r) => programs.report(r),
            None => programs.clear(),
        }
    }));
}

#[cfg(test)]
mod tests {
    use crate::terminal::vt::Terminal;
    #[test]
    fn status_wire_and_hierarchy() {
        let mut t = Terminal::new(80, 24);
        let reply = t.write(b"\x1b]7501;?\x1b\\");
        assert!(String::from_utf8_lossy(&reply).contains("7501;?:states="));
        for b in b"\x1b]7501;state=working:app=build\x1b\\\x1b]7501;state=blocked:id=task/q:kind=auth\x07" {t.write(&[*b]);}
        assert_eq!(t.programs.get("task/q").unwrap().app, "build");
        assert_eq!(t.programs.get("task/q").unwrap().kind, Some("auth"));
        t.write(b"\x1b]7501;state=clear:id=task\x1b\\");
        assert!(t.programs.get("task/q").is_none());
        assert_eq!(t.programs.root().unwrap().state, "working");
        assert!(t.programs.take_changed());
        assert!(!t.programs.take_changed());
    }
    #[test]
    fn state_is_pane_local_and_cleared_at_shell_boundaries() {
        let mut a = Terminal::new(80, 24);
        let b = Terminal::new(80, 24);
        for end in [
            b"\x1b]7501;state=clear\x1b\\".as_slice(),
            b"\x1bc",
            b"\x1b]133;A\x07",
            b"\x1b]133;D;0\x07",
        ] {
            a.write(b"\x1b]7501;state=idle:app=editor\x1b\\");
            assert!(b.programs.root().is_none());
            assert_eq!(a.programs.root().unwrap().app, "editor");
            a.write(end);
            assert!(a.programs.root().is_none(), "{end:?}");
        }
    }
}
