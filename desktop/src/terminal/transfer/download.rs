//! Successful download controls, including the final local filename.
use super::*;
use unicode_segmentation::UnicodeSegmentation;

// Measure the space left by the action button after flex layout. Preserve
// whole grapheme clusters on both sides of the ellipsis.
fn filename_label(name: String) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, w, cx| {
            let mut style = w.text_style();
            style.color = rgb(0xefede7).into();
            let shape = |s: &str| {
                w.text_system().shape_line(
                    s.to_owned().into(),
                    px(13.),
                    &[style.to_run(s.len())],
                    None,
                )
            };
            let mut line = shape(&name);
            if line.width > bounds.size.width {
                let budget = bounds.size.width - shape("…").width - px(1.);
                let fitted = middle_ellipsis(&name, budget, |i| line.x_for_index(i));
                line = shape(&fitted);
            }
            w.with_content_mask(Some(ContentMask { bounds }), |w| {
                let _ = line.paint(bounds.origin, bounds.size.height, w, cx);
            });
        },
    )
    .flex_1()
    .min_w_0()
    .h(px(20.))
}

fn middle_ellipsis(name: &str, budget: Pixels, x: impl Fn(usize) -> Pixels) -> String {
    let end = x(name.len());
    let suffix = name
        .grapheme_indices(true)
        .rev()
        .take_while(|(i, _)| end - x(*i) <= budget * 0.45)
        .last()
        .map_or(name.len(), |(i, _)| i);
    let left = budget - (end - x(suffix));
    let prefix = name
        .grapheme_indices(true)
        .take_while(|(i, _)| *i < suffix && x(*i) <= left)
        .last()
        .map_or(0, |(i, _)| i);
    format!("{}…{}", &name[..prefix], &name[suffix..])
}

impl Pane {
    fn reveal_download(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(t) = self.transfer.as_mut().filter(|t| t.id == id && !t.opening) else {
            return;
        };
        let Some(path) = t.saved.clone() else { return };
        t.opening = true;
        cx.notify();
        let request = cx.background_spawn(async move {
            anyhow::ensure!(path.symlink_metadata()?.is_file(), "文件已移动或删除");
            reveal::show(&path).await
        });
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |p, cx| {
                let Some(card) = p.transfer.as_mut().filter(|t| t.id == id && t.opening) else {
                    return;
                };
                if let Err(err) = result {
                    eprintln!("无法定位文件：{err}");
                    card.failed = true;
                    card.opening = false;
                } else {
                    p.transfer = None;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

pub(super) fn render(
    t: &TransferCard,
    name: &str,
    card: Div,
    close: impl IntoElement,
    cx: &mut Context<Pane>,
) -> AnyElement {
    let id = t.id;
    let color = if t.failed { 0xfe886e } else { 0x9dd08e };
    let title = div()
        .flex()
        .items_center()
        .gap(px(7.))
        .min_w_0()
        .flex_1()
        .when(!t.failed, |row| row.child(icon("check-circle", 17., color)))
        .child(
            div()
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if t.failed { color } else { 0xefede7 }))
                .child(if t.failed {
                    "无法定位文件"
                } else {
                    "下载完成"
                }),
        )
        .when_some(t.average.filter(|_| !t.failed), |row, rate| {
            row.child(
                div()
                    .truncate()
                    .min_w_0()
                    .text_color(rgb(0xb9bbb5))
                    .text_size(px(12.))
                    .child(format!("平均 {}/s", size_label(rate))),
            )
        });
    let open = div()
        .id(("reveal-download", id))
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(5.))
        .px(px(9.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(rgb(0x404c3e))
        .border_1()
        .border_color(rgb(0x596e54))
        .text_color(rgb(0xb6e6a9))
        .text_size(px(12.))
        .child(icon("folder", 15., 0xb6e6a9))
        .child(if t.opening {
            "正在打开"
        } else {
            "打开目录"
        })
        .when(!t.opening, |b| {
            b.cursor_pointer()
                .hover(|b| b.bg(rgb(0x50634d)))
                .on_click(cx.listener(move |p, _, _, cx| p.reveal_download(id, cx)))
        });
    card.id(("download-card", id))
        .on_hover(cx.listener(move |p, over, _, cx| {
            if let Some(card) = p.transfer.as_mut().filter(|t| t.id == id) {
                card.set_paused(*over, cx);
            }
        }))
        .child(div().flex().items_center().child(title).child(close))
        .child(
            div()
                .mt(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon("file", 16., 0xc4c6c0))
                .child(filename_label(name.to_owned()))
                .child(open),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{UnicodeSegmentation, middle_ellipsis, px};

    #[test]
    fn ellipsis_keeps_graphemes_and_extension() {
        let name = "报告👩‍💻é很长的文件名需要省略-2026.tar.gz";
        let fitted = middle_ellipsis(name, px(16.), |i| {
            px(name[..i].graphemes(true).count() as f32)
        });
        assert_eq!(fitted, "报告👩‍💻é很长的文件….tar.gz");
    }
}
