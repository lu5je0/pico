//! External file drops are paste operations. No file is opened or uploaded.
use super::{Notice, Pane};
use gpui::{Context, ExternalPaths, Window};
use std::path::PathBuf;

// Reject the entire drop when a name cannot be represented literally. In
// particular, passing line breaks to an unbracketed PTY could submit input.
fn shell_paths(paths: &[PathBuf]) -> Option<String> {
    let mut result = String::new();
    for path in paths {
        let name = path.to_str()?;
        if !path.is_absolute()
            || name.chars().any(char::is_control)
            || name.contains(['\u{2028}', '\u{2029}'])
        {
            return None;
        }
        if !result.is_empty() {
            result.push(' ');
        }
        if name
            .chars()
            .all(|c| c.is_alphanumeric() || "/._+-".contains(c))
        {
            result.push_str(name);
        } else {
            result.push('\'');
            result.push_str(&name.replace('\'', "'\\''"));
            result.push('\'');
        }
    }
    (!result.is_empty()).then_some(result)
}

impl Pane {
    pub(super) fn drop_files(
        &mut self,
        files: &ExternalPaths,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.exit.is_some() || self.end_request() {
            return;
        }
        let Some(text) = shell_paths(files.paths()) else {
            return;
        };
        self.focus.focus(w);
        cx.emit(Notice::Focus);
        self.mouse_press = Default::default();
        self.paste_text(&text, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::shell_paths;
    use std::path::PathBuf;

    #[test]
    fn pastes_ordered_shell_words_without_pressing_enter() {
        let files = ["/tmp/你好.txt", "/my dir/", "/a'b", "/tmp/$x; $(ls) *"].map(PathBuf::from);
        assert_eq!(
            shell_paths(&files).as_deref(),
            Some(r"/tmp/你好.txt '/my dir/' '/a'\''b' '/tmp/$x; $(ls) *'")
        );
    }

    #[test]
    fn rejects_entire_drop_on_invalid_or_unsafe_name() {
        assert!(shell_paths(&[]).is_none());
        for name in [
            "relative",
            "",
            "/a\nb",
            "/a\r",
            "/\t",
            "/\x1b[201~",
            "/\x7f",
            "/\u{2028}",
        ] {
            assert!(shell_paths(&[PathBuf::from("/ok"), PathBuf::from(name)]).is_none());
        }
        use std::os::unix::ffi::OsStrExt;
        let invalid = std::ffi::OsStr::from_bytes(b"/abc\xff");
        assert!(shell_paths(&[invalid.into()]).is_none());
    }
}
