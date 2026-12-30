//! File paste jobs own their clipboard snapshot and one non-PTY channel.
//! Only the originating pane can run the Lua completion.
use super::*;
use crate::transport::{self, Transfer};
use anyhow::{Context as _, ensure};
use async_channel::Sender;
use pico_core::paste::{self, Item, Source};
use std::{
    fs::File,
    io::{self, Cursor, Read, Write},
    os::fd::OwnedFd,
    os::unix::net::UnixStream,
    process::{Child, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(1 << 60);

pub(super) struct Job {
    id: u64,
    cancelled: Arc<AtomicBool>,
}
impl Job {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release)
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel()
    }
}

#[derive(Clone, PartialEq)]
enum Route {
    Local,
    Sftp(PathBuf, Option<String>),
}
struct Input {
    id: u64,
    cancel: Arc<AtomicBool>,
    updates: Sender<Update>,
    files: Vec<Box<dyn Read>>,
    names: Vec<String>,
}
enum Update {
    Tick(Transfer),
    Done(Result<String>),
}

impl Source for Input {
    fn read(&mut self, i: usize, buf: &mut [u8]) -> io::Result<usize> {
        self.files[i].read(buf)
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire) || self.updates.is_closed()
    }
    fn progress(&mut self, index: usize, done: u64, total: Option<u64>, rate: u64) {
        let _ = self.updates.try_send(Update::Tick(Transfer::Progress {
            id: self.id,
            upload: true,
            name: self.names[index].clone(),
            done,
            total: total.unwrap_or(0),
            bytes_per_second: (rate > 0).then_some(rate),
        }));
    }
}

struct Channel {
    socket: UnixStream,
    child: Child,
    cancel: Arc<AtomicBool>,
}
impl Channel {
    fn new(route: &Route, cancel: Arc<AtomicBool>) -> Result<Self> {
        let Route::Sftp(socket, jump) = route else {
            unreachable!()
        };
        let (a, b) = UnixStream::pair()?;
        a.set_read_timeout(Some(Duration::from_millis(500)))?;
        a.set_write_timeout(Some(Duration::from_secs(12)))?;
        let child = transport::sftp(socket, jump.as_deref())?
            .stdin(Stdio::from(OwnedFd::from(b.try_clone()?)))
            .stdout(Stdio::from(OwnedFd::from(b)))
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self {
            socket: a,
            child,
            cancel,
        })
    }
}
impl Read for Channel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let start = Instant::now();
        loop {
            match self.socket.read(buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) && !self.cancel.load(Ordering::Acquire)
                        && start.elapsed() < Duration::from_secs(20) =>
                {
                    continue;
                }
                v => return v,
            }
        }
    }
}
impl Write for Channel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn file_list(clip: &ClipboardItem) -> Result<Vec<String>> {
    let raw = clip.text().context("剪贴板没有文件")?;
    let paths: Vec<String> = match clip.metadata().map(String::as_str) {
        Some("application/x-finder-paths") => raw.lines().map(str::to_owned).collect(),
        Some("text/uri-list") => raw
            .lines()
            .filter(|s| !s.starts_with('#') && !s.is_empty())
            .map(|s| {
                let url = url::Url::parse(s)?;
                ensure!(
                    url.scheme() == "file" && url.query().is_none() && url.fragment().is_none(),
                    "只能粘贴本机文件"
                );
                url.to_file_path()
                    .ok()
                    .and_then(|p| p.into_os_string().into_string().ok())
                    .context("不是有效的本机文件链接")
            })
            .collect::<Result<_>>()?,
        _ => anyhow::bail!("剪贴板没有文件"),
    };
    paste::paths_text(&paths)?;
    Ok(paths)
}

fn run(clip: ClipboardItem, route: Route, mut input: Input) -> Result<String> {
    let mut items = Vec::new();
    if matches!(clip.entries().first(), Some(ClipboardEntry::Image(_))) {
        let Some(ClipboardEntry::Image(image)) = clip.into_entries().next() else {
            unreachable!()
        };
        let ext = match image.format {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Webp => "webp",
            ImageFormat::Gif => "gif",
            ImageFormat::Bmp => "bmp",
            ImageFormat::Tiff => "tiff",
            ImageFormat::Svg => "svg",
        };
        ensure!(!image.bytes.is_empty(), "剪贴板图片为空");
        items.push(Item {
            name: format!("clipboard.{ext}"),
            size: Some(image.bytes.len() as u64),
        });
        input.files.push(Box::new(Cursor::new(image.bytes)));
    } else {
        let paths = file_list(&clip)?;
        if route == Route::Local {
            return Ok(paste::paths_text(&paths)?);
        }
        for path in paths {
            ensure!(
                std::fs::symlink_metadata(&path)?.is_file(),
                "只支持普通文件，请先将目录打包"
            );
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)?;
            let meta = file.metadata()?;
            ensure!(meta.is_file(), "文件类型已改变");
            let name = std::path::Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .context("无效文件名")?
                .to_owned();
            items.push(Item {
                name,
                size: Some(meta.len()),
            });
            input.files.push(Box::new(file));
        }
    }
    input.names = items.iter().map(|i| i.name.clone()).collect();
    match route {
        Route::Local => Ok(paste::save_local(&items, &mut input)?),
        Route::Sftp(_, _) => {
            let channel = Channel::new(&route, input.cancel.clone())?;
            paste::upload(&items, &mut input, channel)
                .context("文件上传失败，请检查目标机 SFTP 和跳板机 pico-server 版本")
        }
    }
}
use std::os::unix::fs::OpenOptionsExt;

impl Pane {
    fn paste_route(&self) -> Result<Route> {
        let mux = match &self.target {
            Target::Mux { link, .. } => Some(link),
            Target::Local { .. } => self
                .ssh_lease
                .as_ref()
                .filter(|(_, lease)| !lease.disconnected())
                .map(|(link, _)| link),
            Target::Ssh { jump, .. } => {
                let socket = self.multiplex.clone().context("SSH 连接未就绪")?;
                let session = jump.as_ref().and_then(|_| self.id.clone());
                return Ok(Route::Sftp(socket, session));
            }
        };
        Ok(match mux {
            Some(m) => Route::Sftp(transport::mux::Mux::path(&m.id), None),
            None => Route::Local,
        })
    }
    pub(crate) fn prepare_paste(
        &mut self,
        clip: ClipboardItem,
        complete: mlua::Function,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            !self.transfer_busy() && self.paste_job.is_none(),
            "已有传输正在进行"
        );
        ensure!(!self.previewing() && self.exit.is_none(), "请先激活会话");
        let route = self.paste_route()?;
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = async_channel::bounded(4);
        let target = route.clone();
        let stop = cancel.clone();
        std::thread::Builder::new()
            .name("pico-paste".into())
            .spawn(move || {
                let input = Input {
                    id,
                    cancel: stop,
                    updates: tx.clone(),
                    files: vec![],
                    names: vec![],
                };
                let result = run(clip, target, input);
                let _ = tx.send_blocking(Update::Done(result));
            })?;
        self.paste_job = Some(Job {
            id,
            cancelled: cancel,
        });
        self.begin_paste(id, cx);
        let app = self.programs().root().map(|p| p.app.clone());
        cx.spawn(async move |this, cx| {
            while let Ok(update) = rx.recv().await {
                if this
                    .update(cx, |p, cx| {
                        if p.paste_job.as_ref().is_none_or(|j| j.id != id) {
                            return false;
                        }
                        match update {
                            Update::Tick(t) => p.transfer_event(t, cx),
                            Update::Done(result) => {
                                let job = p.paste_job.take().unwrap();
                                let result = (|| -> Result<()> {
                                    ensure!(!job.cancelled.load(Ordering::Acquire), "已取消粘贴");
                                    let paths = result?;
                                    ensure!(
                                        p.exit.is_none()
                                            && !p.previewing()
                                            && p.paste_route()? == route
                                            && p.programs().root().map(|e| &e.app) == app.as_ref(),
                                        "会话或前台程序已变化，未粘贴"
                                    );
                                    let text = complete.call::<String>(paths)?;
                                    ensure!(
                                        !text.chars().any(char::is_control),
                                        "路径文本包含控制字符"
                                    );
                                    p.paste_text(&text, cx);
                                    Ok(())
                                })();
                                p.transfer_event(
                                    Transfer::Finished {
                                        id,
                                        success: result.is_ok(),
                                        detail: result.err().map_or_else(
                                            || "已粘贴路径".into(),
                                            |e| format!("{e:#}"),
                                        ),
                                    },
                                    cx,
                                );
                                return false;
                            }
                        }
                        true
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ClipboardItem,file_list};
    #[test]
    fn only_native_file_lists_select_files() {
        let url = "file:///tmp/one%20two\r\nfile:///tmp/%E4%B8%AD\r\n";
        assert!(file_list(&ClipboardItem::new_string(url.into())).is_err());
        let list =
            |s: &str| ClipboardItem::new_string_with_metadata(s.into(), "text/uri-list".into());
        assert_eq!(file_list(&list(url)).unwrap(), ["/tmp/one two", "/tmp/中"]);
        for bad in [
            "https://example.org",
            "file://remote/path",
            "file:///tmp/a%0ab",
        ] {
            assert!(file_list(&list(bad)).is_err());
        }
    }
}
