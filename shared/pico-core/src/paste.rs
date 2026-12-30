//! One clipboard batch belongs to one explicit paste. The transport supplies a
//! private SFTP channel or an authenticated Termux stream, never the shell PTY.
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    time::{Duration, Instant},
};

#[cfg(feature = "ffi")]
mod ffi;
mod sftp;

const BLOCK: usize = 32 * 1024;
pub const MAX_ITEMS: usize = 64;

#[derive(Debug, Deserialize)]
pub struct Item {
    pub name: String,
    pub size: Option<u64>,
}

pub trait Source {
    /// Open one clipboard item at a time. Zero means EOF.
    fn read(&mut self, index: usize, bytes: &mut [u8]) -> io::Result<usize>;
    fn cancelled(&self) -> bool;
    fn progress(&mut self, index: usize, bytes: u64, total: Option<u64>, speed: u64);
}

fn check(ok: bool, msg: &'static str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(msg))
    }
}

// Clipboard names are suggestions, not local paths or shell syntax. Generated
// names are directly usable both in shell commands and in Codex input.
fn names(items: &[Item]) -> io::Result<Vec<String>> {
    check(
        !items.is_empty() && items.len() <= MAX_ITEMS,
        "一次可粘贴 1 至 64 个文件",
    )?;
    let mut used = HashSet::new();
    let mut result = Vec::new();
    for item in items {
        let mut name = String::new();
        for c in item.name.chars() {
            if name.len() >= 196 {
                break;
            }
            name.push(if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            });
        }
        if name.trim_matches('.').is_empty() {
            name = "file".into()
        }
        let mut unique = name.clone();
        let mut i = 1;
        while !used.insert(unique.clone()) {
            i += 1;
            unique = format!("{i}-{name}");
        }
        result.push(unique);
    }
    Ok(result)
}

fn temporary() -> io::Result<String> {
    let mut id = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut id)?;
    Ok(format!("/tmp/pico-{:032x}", u128::from_ne_bytes(id)))
}

pub fn paths_text(paths: &[String]) -> io::Result<String> {
    check(
        !paths.is_empty() && paths.len() <= MAX_ITEMS,
        "文件数量无效",
    )?;
    let mut result = String::new();
    for path in paths {
        check(
            Path::new(path).is_absolute()
                && !path
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
            "文件路径无效",
        )?;
        if !result.is_empty() {
            result.push(' ')
        }
        if path
            .chars()
            .all(|c| c.is_alphanumeric() || "/._-+".contains(c))
        {
            result.push_str(path);
        } else {
            result.push('\'');
            result.push_str(&path.replace('\'', "'\\''"));
            result.push('\'');
        }
    }
    Ok(result)
}

trait Sink {
    fn begin(&mut self) -> io::Result<String>;
    fn open(&mut self, path: &str) -> io::Result<()>;
    fn write_block(&mut self, offset: u64, data: &[u8]) -> io::Result<u64>;
    fn close(&mut self) -> io::Result<()>;
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn rollback(&mut self, dir: &str, paths: &[String]);
}

fn batch(items: &[Item], src: &mut impl Source, mut dst: impl Sink) -> io::Result<String> {
    let names = names(items)?;
    let total = items.iter().try_fold(0u64, |n, f| n.checked_add(f.size?));
    let start = Instant::now();
    let mut reported = start;
    let mut done = 0u64;
    let mut buf = vec![0u8; BLOCK];
    let mut paths = vec![];
    check(!src.cancelled(), "已取消粘贴")?;
    let dir = dst.begin()?;
    let result = (|| {
        for (index, name) in names.iter().enumerate() {
            check(!src.cancelled(), "已取消粘贴")?;
            let path = format!("{dir}/{name}");
            src.progress(index, done, total, 0);
            dst.open(&path)?;
            paths.push(path);
            let mut offset = 0u64;
            loop {
                check(!src.cancelled(), "已取消粘贴")?;
                let n = src.read(index, &mut buf)?;
                if n == 0 {
                    break;
                }
                check(n <= BLOCK, "无效的文件块")?;
                let confirmed = dst.write_block(offset, &buf[..n])?;
                offset += n as u64;
                if reported.elapsed() >= Duration::from_millis(70) {
                    let bytes = done + confirmed;
                    src.progress(
                        index,
                        bytes,
                        total,
                        (bytes as f64 / start.elapsed().as_secs_f64()) as u64,
                    );
                    reported = Instant::now();
                }
            }
            check(
                items[index].size.is_none_or(|size| offset == size),
                "文件长度已变化，请重新复制",
            )?;
            dst.close()?;
            done += offset;
            src.progress(
                index,
                done,
                total,
                (done as f64 / start.elapsed().as_secs_f64()) as u64,
            );
        }
        check(!src.cancelled(), "已取消粘贴")?;
        let text = paths_text(&paths)?;
        dst.finish()?;
        Ok(text)
    })();
    if result.is_err() {
        dst.rollback(&dir, &paths)
    }
    result
}

pub fn upload(
    items: &[Item],
    src: &mut impl Source,
    channel: impl Read + Write,
) -> io::Result<String> {
    batch(items, src, sftp::Sftp::new(channel))
}

struct Local(Option<File>);
impl Sink for Local {
    fn begin(&mut self) -> io::Result<String> {
        let dir = temporary()?;
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(dir)
    }
    fn open(&mut self, path: &str) -> io::Result<()> {
        self.0 = Some(
            File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?,
        );
        Ok(())
    }
    fn write_block(&mut self, offset: u64, data: &[u8]) -> io::Result<u64> {
        self.0.as_mut().unwrap().write_all(data)?;
        Ok(offset + data.len() as u64)
    }
    fn close(&mut self) -> io::Result<()> {
        self.0.take().unwrap().flush()
    }
    fn rollback(&mut self, dir: &str, paths: &[String]) {
        self.0.take();
        for path in paths {
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_dir(dir);
    }
}
pub fn save_local(items: &[Item], src: &mut impl Source) -> io::Result<String> {
    batch(items, src, Local(None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Fixture {
        data: Vec<io::Cursor<Vec<u8>>>,
        cancel_after: Option<u64>,
        events: Vec<u64>,
    }
    impl Source for Fixture {
        fn read(&mut self, i: usize, b: &mut [u8]) -> io::Result<usize> {
            self.data[i].read(b)
        }
        fn cancelled(&self) -> bool {
            self.cancel_after
                .is_some_and(|n| self.data[0].position() >= n)
        }
        fn progress(&mut self, _: usize, done: u64, _: Option<u64>, _: u64) {
            self.events.push(done);
        }
    }

    #[test]
    fn paths_are_quoted_and_cannot_type_a_command() {
        assert_eq!(
            paths_text(&["/tmp/中文".into(), "/tmp/a 'b$".into()]).unwrap(),
            r#"/tmp/中文 '/tmp/a '\''b$'"#
        );
        for path in ["no", "/tmp/\r", "/tmp/\n", "/tmp/\x1b"] {
            assert!(paths_text(&[path.into()]).is_err());
        }
    }
    #[test]
    fn clipboard_batch_uses_private_files_and_handles_empty_items() {
        let data = vec![0xab; BLOCK * 26 + 21];
        let items = [
            Item {
                name: "图 片.png".into(),
                size: None,
            },
            Item {
                name: "图 片.png".into(),
                size: Some(0),
            },
        ];
        let mut src = Fixture {
            data: vec![io::Cursor::new(data.clone()), io::Cursor::new(vec![])],
            cancel_after: None,
            events: vec![],
        };
        let text = save_local(&items, &mut src).unwrap();
        let paths = text.split(' ').map(Path::new).collect::<Vec<_>>();
        assert_eq!(paths.len(), 2);
        assert!(paths[0].ends_with("图_片.png") && paths[1].ends_with("2-图_片.png"));
        assert_eq!(fs::read(paths[0]).unwrap(), data);
        assert!(fs::read(paths[1]).unwrap().is_empty());
        assert_eq!(src.events.last(), Some(&(data.len() as u64)));
        let dir = paths[0].parent().unwrap();
        assert_eq!(fs::metadata(dir).unwrap().permissions().mode() & 0o077, 0);
        for path in paths {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}
