//! One prompt per negotiated transfer. A picker result cannot cross a tab
//! restart, a cancelled transfer, or a later request with a different ID.
mod download;
mod reveal;
use super::*;
use crate::{app::icon, transport::Transfer};

#[derive(Default)]
pub(super) struct TransferCard {
    id: u64,
    label: String,
    detail: String,
    progress: Option<f32>,
    average: Option<u64>,
    finished: bool,
    failed: bool,
    saved: Option<PathBuf>,
    opening: bool,
    remaining: Duration,
    timer: Option<(Instant, Task<()>)>,
}

impl TransferCard {
    // Dropping the task also cancels the timer when another card replaces this one.
    fn set_paused(&mut self, paused: bool, cx: &mut Context<Pane>) {
        if paused {
            if let Some((start, _)) = self.timer.take() {
                self.remaining = self.remaining.saturating_sub(start.elapsed());
            }
        } else if self.timer.is_none() {
            let delay = self.remaining;
            let id = self.id;
            let task = cx.spawn(async move |this, cx| {
                Timer::after(delay).await;
                let _ = this.update(cx, |p, cx| {
                    if p.transfer
                        .as_ref()
                        .is_some_and(|t| t.id == id && t.finished)
                    {
                        p.transfer = None;
                        cx.notify();
                    }
                });
            });
            self.timer = Some((Instant::now(), task));
        }
    }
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

async fn pick_file(cx: &AsyncApp, upload: bool, name: &str) -> anyhow::Result<Option<PathBuf>> {
    if upload {
        let picker = cx.update(|cx| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("上传到 SSH 会话".into()),
            })
        })?;
        picker
            .await??
            .map(|paths| {
                paths
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("未返回可用的本地文件"))
            })
            .transpose()
    } else {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let dir = home.join("Downloads");
        let picker = cx.update(|cx| {
            cx.prompt_for_new_path(if dir.is_dir() { &dir } else { &home }, Some(name))
        })?;
        picker.await?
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
            ..Default::default()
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
                    ..Default::default()
                });
                let generation = self.generation;
                cx.spawn(async move |this, cx| {
                    let path = pick_file(cx, upload, &name).await;
                    let _ = this.update(cx, |p, _| {
                        if p.generation == generation
                            && p.transfer
                                .as_ref()
                                .is_some_and(|t| t.id == id && !t.finished)
                            && let Some(pty) = &p.pty
                        {
                            pty.choose_file(id, path);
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
                    card.label = format!("{direction}  {name}");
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
                saved,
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
                let mut card = TransferCard {
                    id,
                    label,
                    detail,
                    average,
                    finished: true,
                    failed: !success,
                    remaining: Duration::from_secs(if saved.is_some() {
                        6
                    } else if success {
                        3
                    } else {
                        7
                    }),
                    saved,
                    ..Default::default()
                };
                card.set_paused(false, cx);
                self.transfer = Some(card);
            }
        }
        cx.notify()
    }

    pub(super) fn transfer_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.transfer.as_ref()?;
        let id = t.id;
        let color = if t.failed { 0xfe886e } else { 0x9dd08e };
        let card = div()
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
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let close = div()
            .id("stop-transfer")
            .flex_shrink_0()
            .px(px(5.))
            .py(px(2.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(0x4c4d4b)))
            .text_color(rgb(0xd2d2d1))
            .map(|button| {
                if t.saved.is_some() {
                    button
                        .size(px(22.))
                        .p_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("close", 14., 0xbfc0bb))
                } else {
                    button.child(if t.finished { "关闭" } else { "取消" })
                }
            })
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
            }));
        if let Some(path) = &t.saved {
            let name = path.file_name()?.to_str()?;
            return Some(download::render(t, name, card, close, cx));
        }
        Some(
            card.child(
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
                    .child(close),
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
    fn transfer_size_uses_binary_units() {
        assert_eq!(super::size_label(1536), "1.5 KiB");
    }
}
