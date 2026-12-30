//! One prompt per negotiated transfer. A picker result cannot cross a tab
//! restart, a cancelled transfer, or a later request with a different ID.
use super::*;
use crate::transport::Transfer;
use std::path::Path;

pub(super) struct TransferCard {
    id: u64,
    label: String,
    detail: String,
    progress: Option<f32>,
    average: Option<u64>,
    finished: bool,
    failed: bool,
}

fn size_label(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut n = bytes as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB"] {
        n /= 1024.;
        if n < 1024. || unit == "TiB" {
            return format!("{n:.1} {unit}");
        }
    }
    unreachable!()
}

fn basename(name: &str) -> &str {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        "download"
    } else {
        name
    }
}

impl Pane {
    pub(super) fn transfer_busy(&self) -> bool {
        self.transfer.as_ref().is_some_and(|t| !t.finished)
    }

    pub(super) fn begin_paste(&mut self, id: u64, cx: &mut Context<Self>) {
        self.transfer = Some(TransferCard {
            id,
            label: "准备文件".into(),
            detail: "正在准备粘贴…".into(),
            progress: None,
            average: None,
            finished: false,
            failed: false,
        });
        cx.notify();
    }

    pub(super) fn transfer_event(&mut self, event: Transfer, cx: &mut Context<Self>) {
        match event {
            Transfer::Pick {
                id,
                upload,
                name,
                size,
            } => {
                if self.previewing() {
                    if let Some(pty) = &self.pty {
                        pty.cancel_transfer(id)
                    }
                    return;
                }
                let name = basename(&name);
                self.transfer = Some(TransferCard {
                    id,
                    label: if upload {
                        "选择要上传的文件".into()
                    } else {
                        format!("保存 {name}")
                    },
                    detail: if upload {
                        "等待选择".into()
                    } else {
                        size_label(size)
                    },
                    progress: None,
                    average: None,
                    finished: false,
                    failed: false,
                });
                let generation = self.generation;
                let pick = upload.then(|| {
                    cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("上传到 SSH 会话".into()),
                    })
                });
                let save = (!upload).then(|| {
                    let home = std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("."));
                    let dir = home.join("Downloads");
                    cx.prompt_for_new_path(if dir.is_dir() { &dir } else { &home }, Some(name))
                });
                cx.spawn(async move |this, cx| {
                    let path = if let Some(rx) = pick {
                        rx.await
                            .ok()
                            .and_then(Result::ok)
                            .flatten()
                            .and_then(|paths| paths.into_iter().next())
                    } else if let Some(rx) = save {
                        rx.await.ok().and_then(Result::ok).flatten()
                    } else {
                        None
                    };
                    let _ = this.update(cx, |p, _| {
                        if p.generation == generation
                            && p.transfer
                                .as_ref()
                                .is_some_and(|t| t.id == id && !t.finished)
                            && let Some(pty) = &p.pty
                        {
                            pty.choose_file(id, path.filter(|path| Path::is_absolute(path)));
                        }
                    });
                })
                .detach();
            }
            Transfer::Progress {
                id,
                upload,
                name,
                done,
                total,
                bytes_per_second,
            } => {
                if let Some(card) = self.transfer.as_mut().filter(|t| t.id == id && !t.finished) {
                    let direction = if upload { "上传" } else { "下载" };
                    card.label = format!("{direction}  {}", basename(&name));
                    card.detail = format!("{} / {}", size_label(done), size_label(total));
                    if let Some(speed) = bytes_per_second {
                        card.detail
                            .push_str(&format!("  ·  {}/s", size_label(speed)));
                    }
                    if done == total {
                        card.average = bytes_per_second;
                    }
                    card.progress = Some(if total == 0 {
                        1.
                    } else {
                        done.min(total) as f32 / total as f32
                    });
                }
            }
            Transfer::Finished {
                id,
                success,
                detail,
            } => {
                if self
                    .transfer
                    .as_ref()
                    .is_some_and(|card| card.id != id && !card.finished)
                {
                    return;
                }
                let average = self
                    .transfer
                    .as_ref()
                    .filter(|t| t.id == id)
                    .and_then(|t| t.average);
                let label = match (success, average) {
                    (true, Some(rate)) => format!("传输完成  ·  平均 {}/s", size_label(rate)),
                    (true, None) => "传输完成".into(),
                    (false, _) => "传输已停止".into(),
                };
                self.transfer = Some(TransferCard {
                    id,
                    label,
                    detail,
                    progress: None,
                    average: None,
                    finished: true,
                    failed: !success,
                });
                let generation = self.generation;
                cx.spawn(async move |this, cx| {
                    Timer::after(Duration::from_secs(if success { 3 } else { 7 })).await;
                    let _ = this.update(cx, |p, cx| {
                        if p.generation == generation
                            && p.transfer
                                .as_ref()
                                .is_some_and(|t| t.id == id && t.finished)
                        {
                            p.transfer = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify()
    }

    pub(super) fn transfer_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.transfer.as_ref()?;
        let id = t.id;
        let color = if t.failed { 0xfe886e } else { 0x9dd08e };
        Some(
            div()
                .absolute()
                .top(px(12.))
                .right(px(12.))
                .w(px(318.))
                .max_w_full()
                .p(px(12.))
                .occlude()
                .cursor_default()
                .bg(rgb(0x333432))
                .rounded(px(9.))
                .border_1()
                .border_color(rgb(0x515250))
                .shadow_md()
                .text_size(px(13.))
                .line_height(px(20.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(0xefede7))
                                .child(t.label.clone()),
                        )
                        .child(
                            div()
                                .id("stop-transfer")
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|d| d.bg(rgb(0x4c4d4b)))
                                .text_color(rgb(0xd2d2d1))
                                .child(if t.finished { "关闭" } else { "取消" })
                                .on_click(cx.listener(move |p, _, _, cx| {
                                    if let Some(t) = &p.transfer
                                        && t.id == id
                                    {
                                        if t.finished {
                                            p.transfer = None
                                        } else if let Some(job) = &p.paste_job {
                                            job.cancel();
                                        } else if let Some(pty) = &p.pty {
                                            pty.cancel_transfer(id)
                                        }
                                        cx.notify()
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(if t.finished { color } else { 0xc4c6c0 }))
                        .child(t.detail.clone()),
                )
                .when_some(t.progress, |d, progress| {
                    d.child(
                        div()
                            .mt(px(8.))
                            .h(px(3.))
                            .w_full()
                            .rounded_full()
                            .bg(rgb(0x515250))
                            .child(
                                div()
                                    .rounded_full()
                                    .h_full()
                                    .w(relative(progress))
                                    .bg(rgb(color)),
                            ),
                    )
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn remote_name_is_never_a_path() {
        for bad in [
            "",
            "..",
            "./here",
            "../../escape",
            "/tmp/file",
            "dir\\name",
            "a\nb",
        ] {
            assert_eq!(super::basename(bad), "download");
        }
        assert_eq!(super::basename("报告 1.txt"), "报告 1.txt");
        assert_eq!(super::size_label(1536), "1.5 KiB");
    }
}
