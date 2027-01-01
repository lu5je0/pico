//! Inline vector assets shared by the tab bar and menus.
use gpui::{prelude::*, *};
use std::borrow::Cow;

pub struct Icons;
impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let shape = match path {
            "panel.svg" => {
                return Ok(Some(Cow::Borrowed(include_bytes!(
                    "../../assets/panel.svg"
                ))));
            }
            "settings.svg" => {
                "M10 2h4l.8 2.7 2 .9 2.5-1.3 2.4 3-1.8 2.1.5 2.2 2.2 1.3-1 3.7-2.7.2-1.5 1.7.3 2.7-3.5 1.5-1.9-2.1h-2.1l-1.9 2-3.4-1.8.6-2.6-1.4-1.7-2.8-.4-.7-3.6 2.3-1.3.5-2.1-1.6-2.3 2.4-2.7 2.6 1.2 2-.9Z M15.7 12a3.7 3.7 0 1 1-7.4 0 3.7 3.7 0 0 1 7.4 0"
            }
            "multigrid.svg" => "M4 3.5H20Q22 3.5 22 5.5V18.5Q22 20.5 20 20.5H4Q2 20.5 2 18.5V5.5Q2 3.5 4 3.5Z M13 4V20 M13 12H22",
            "more.svg" => "M4 12h.4m7.4 0h.4m7.4 0h.4",
            "enter.svg" => "M20 5v7a2 2 0 0 1-2 2H4m5-5-5 5 5 5",
            "history.svg" => "M3 5v6h6 M3 11a9 9 0 1 1 2 7 M12 7v5l4 2",
            "recover.svg" => {
                "M6 3h12 M4.5 7h15A2.5 2.5 0 0 1 22 9.5v9a2.5 2.5 0 0 1-2.5 2.5h-15A2.5 2.5 0 0 1 2 18.5v-9A2.5 2.5 0 0 1 4.5 7Z M7 11l3 3-3 3 M13 17h4"
            }
            "paint.svg" => "M12 3a9 9 0 0 0 0 18h1a2 2 0 0 0 1.5-3.4A2.2 2.2 0 0 1 16 14h2a3 3 0 0 0 3-3C21 6.6 17 3 12 3Z M7 11h.1 M10 7.5h.1 M15 7.5h.1",
            "minus.svg" => "M5 12h14",
            "newtab.svg" => "M11 19H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v4M3 9h16M14 17h8M18 13v8",
            "move.svg" => "M3 4h10M3 9h10M3 14h5M11 17h10m-4-4 4 4-4 4",
            "split-h.svg" => "M4 4h16q2 0 2 2v12q0 2-2 2H4q-2 0-2-2V6q0-2 2-2Z M3 12h18",
            "plus.svg" => "M5 12h14 M12 5v14",
            "search.svg" => "M17.5 10a7.5 7.5 0 1 0-15 0a7.5 7.5 0 0 0 15 0ZM15.5 15.5l6 6",
            "local.svg" => {
                "M4 4H20Q22 4 22 6V16Q22 18 20 18H4Q2 18 2 16V6Q2 4 4 4Z M8 21H16 M12 18V21 M6 8l3 3-3 3 M12 14h4"
            }
            "laptop.svg" => "M4 17V6Q4 4 6 4H18Q20 4 20 6V17 M3 17h18l2 2q0 1-2 1H3q-2 0-2-1z",
            "terminal.svg" => "M4 3h16q2 0 2 2v14q0 2-2 2H4q-2 0-2-2V5q0-2 2-2Z M2 8h20 M6 12l3 3-3 3 M12 18h5",
            "route.svg" => "M2 12h20m-5-5 5 5-5 5",
            "eye.svg" => "M2 12Q12-3 22 12Q12 27 2 12Z M15 12a3 3 0 1 0-6 0 3 3 0 1 0 6 0",
            "eye-off.svg" => "M3 3l18 18 M6 6Q3 8 2 12Q8 22 16 18 M10 5Q17 4 22 12L19 16 M9 9a4 4 0 0 0 6 6",
            "pulse.svg" => "M2 12h5l3-9 5 18 3-9h4",
            "upload.svg" => "M12 16V3m-6 6 6-6 6 6M3 21h18",
            "via.svg" => "M4 5v7a3 3 0 0 0 3 3h13m-5-5 5 5-5 5",
            "close.svg" => "M5 5l14 14 M5 19L19 5",
            "hide.svg" => "M12 3v11 M7 9l5 5 5-5 M4 15v4a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-4",
            "down.svg" => "M5 9l7 6 7-6",
            "minimize.svg" => "M5 9.2l7 5.6 7-5.6",
            "maximize.svg" => "M5 14.8l7-5.6 7 5.6",
            "up.svg" => "M5 15l7-6 7 6",
            "server.svg" => {
                "M4 3h16a1 1 0 0 1 1 1v6H3V4a1 1 0 0 1 1-1Z M3 14h18v6a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1Z M7 6.5h1 M7 17.5h1"
            }
            "sidebar.svg" => "M4 4h16q2 0 2 2v12q0 2-2 2H4q-2 0-2-2V6q0-2 2-2Z M9 4v16",
            "nvim.svg" => return Ok(Some(Cow::Borrowed(br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="#70b6e0" d="M2 6 7 1v22l-5-5Z"/><path fill="#85bd71" d="M17 1l5 5v12l-5 5Z"/><path fill="#88c6b2" d="M7 1l10 16v6L7 7Z"/></svg>"##))),
            "codex.svg" => "M8.5 19H7a5 5 0 0 1-2-9.6 7.3 7.3 0 0 1 14.1-.4 5.2 5.2 0 0 1-1.3 10H15M9 9.8l2.8 2.7L9 15.2 M14 15h2.4",
            "layers.svg" => "M2 7l10-5 10 5-10 5z M2 12l10 5 10-5M2 17l10 5 10-5",
            "chart.svg" => "M4 19v-6M9.3 19V4M14.7 19V9M20 19V6",
            "folder.svg" => "M2 7V5a2 2 0 0 1 2-2h5l3 3h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2z M2 9h20",
            "build.svg" => "M12 2l9 5v10l-9 5-9-5V7z M3 7l9 5 9-5 M12 12v10 M7.5 4.5l9 5",
            "git.svg" => "M12 2L2 12l10 10 10-10z M7 7l8 8m-5-5v6",
            "code.svg" => "M7 7l-5 5 5 5 M17 7l5 5-5 5 M14 4l-4 16",
            "spark.svg" => "M12 2Q13 11 22 12Q13 13 12 22Q11 13 2 12Q11 11 12 2Z",
            "split.svg" => "M4 4h16q2 0 2 2v12q0 2-2 2H4q-2 0-2-2V6q0-2 2-2Z M12 4v16",
            "shell.svg" => "M4 5l7 7-7 7 M13 19h7",
            "right.svg" => "M9 5l7 7-7 7",
            "back.svg" => "M14 5l-7 7 7 7",
            "check.svg" => "M4 12l5 5L20 6",
            "check-circle.svg" => "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0 M7.5 12l3 3 6-6",
            "file.svg" => "M5 4a2 2 0 0 1 2-2h7l5 5v13a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2z M14 2v6h5",
            "edit.svg" => "M4 16L17 3l4 4L8 20l-5 1z M14 6l4 4",
            "refresh.svg" => {
                "M20 3v6h-6 M4 21v-6h6 M20 9a8.5 8.5 0 0 0-15-3 M4 15a8.5 8.5 0 0 0 15 3"
            }
            "copy.svg" => "M9 8h12v13H9z M6 16H3V3h12v2",
            _ => return Ok(None),
        };
        let data = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path d="{shape}" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        );
        Ok(Some(Cow::Owned(data.into_bytes())))
    }
    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(vec![])
    }
}
pub fn icon(name: &'static str, n: f32, color: u32) -> Svg {
    svg()
        .path(format!("{name}.svg"))
        .size(px(n))
        .text_color(rgb(color))
}
