use super::*;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};

pub const HELP: &str = "pico ls                                    列出当前标签内的窗格（JSON）
pico focus ID                              聚焦指定窗格
pico close ID                              关闭指定窗格，等同点击关闭
pico split [right|left|down|up] [选项] [-- 程序 参数...]
pico new-tab [--cwd 目录] [--wait] [-- 程序 参数...]

  --size 40%      设置新分屏所占比例（10% 到 90%，默认 50%）
  --keep-focus    焦点留在原窗格
  --cwd 目录      默认使用调用方当前目录
  --wait          等待指定程序退出，调用方退出时一并关闭程序窗格

不指定程序时打开本地登录 Shell。指定程序时直接在临时 PTY 中运行，退出即关闭。
仅限本机 pico 终端，指定窗格的命令仅作用于调用方所在标签。
例  pico split right --keep-focus -- terminal-browser open https://example.org";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    version: u8,
    cwd: PathBuf,
    args: Vec<String>,
}

fn parse(args: &[String], base: &Path) -> Result<Action> {
    ensure!(
        base.is_absolute() && args.iter().all(|s| !s.contains('\0')),
        "无效的目录或参数"
    );
    let Some((op, rest)) = args.split_first() else {
        bail!("请指定命令，参见 pico --help")
    };
    match op.as_str() {
        "ls" if rest.is_empty() => return Ok(Action::List),
        "focus" | "close" if rest.len() == 1 => {
            let id = rest[0].parse().context("需要 pico ls 中的窗格 ID")?;
            return Ok(if op == "focus" {
                Action::Focus(id)
            } else {
                Action::Close(id)
            });
        }
        "split" | "new-tab" => {}
        _ => bail!("命令或参数错误，参见 pico --help"),
    }
    let mut it = rest.iter().peekable();
    let mut split = if op == "split" {
        let dir = match it.peek() {
            Some(s) if !s.starts_with('-') => it.next().unwrap().as_str(),
            _ => "right",
        };
        ensure!(
            matches!(dir, "right" | "left" | "up" | "down"),
            "分屏方向应为 right、left、down 或 up"
        );
        Some(Split {
            vertical: matches!(dir, "right" | "left"),
            before: matches!(dir, "left" | "up"),
            size: 0.5,
        })
    } else {
        None
    };
    let (mut cwd, mut keep_focus, mut wait) = (base.to_owned(), false, false);
    let mut explicit_cwd = false;
    let mut argv = Vec::new();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--" => {
                argv = it.cloned().collect();
                ensure!(argv.first().is_some_and(|s| !s.is_empty()), "-- 后缺少程序");
                break;
            }
            "--cwd" => {
                let dir = it
                    .next()
                    .filter(|d| !d.is_empty())
                    .context("--cwd 缺少目录")?;
                explicit_cwd = true;
                cwd = base.join(dir);
            }
            "--keep-focus" if split.is_some() => keep_focus = true,
            "--wait" => wait = true,
            "--size" if split.is_some() => {
                let percent: u8 = it
                    .next()
                    .and_then(|v| v.strip_suffix('%'))
                    .context("--size 需要百分比，如 40%")?
                    .parse()?;
                ensure!((10..=90).contains(&percent), "分屏比例应为 10% 到 90%");
                split.as_mut().unwrap().size = f32::from(percent) / 100.;
            }
            _ => bail!("未知选项 {flag}，在程序名前加 --"),
        }
    }
    ensure!(!wait || !argv.is_empty(), "--wait 需要指定程序");
    Ok(Action::Open(Open {
        inherit_ssh: split.is_some() && !explicit_cwd && argv.is_empty(),
        cwd,
        split,
        keep_focus,
        wait,
        argv,
    }))
}

pub(super) fn decode(bytes: &[u8]) -> Result<Action> {
    ensure!(
        bytes.len() <= LIMIT && bytes.ends_with(b"\n"),
        "控制请求过长或不完整"
    );
    let wire: Wire = serde_json::from_slice(bytes)?;
    ensure!(wire.version == 1, "不支持的控制协议");
    if let [op, id, term, label] = wire.args.as_slice()
        && op == "ssh-session"
    {
        return Ok(Action::SshSession(crate::transport::ssh_cli::Mux::new(
            id, term, label,
        )?));
    }
    parse(&wire.args, &wire.cwd)
}

pub fn run(args: Vec<String>) -> Result<i32> {
    if args.is_empty()
        || args
            .iter()
            .take_while(|s| s.as_str() != "--")
            .any(|s| matches!(s.as_str(), "-h" | "--help"))
    {
        println!("{HELP}");
        return Ok(0);
    }
    let cwd = env::current_dir()?;
    let action = parse(&args, &cwd)?;
    let wait = matches!(&action, Action::Open(o) if o.wait);
    if let Action::Open(o) = &action {
        ensure!(o.cwd.is_dir(), "工作目录不存在");
    }
    let socket = request(args, cwd)?;
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    loop {
        line.clear();
        ensure!(
            reader.by_ref().take(65536).read_line(&mut line)? > 0,
            "窗格已关闭"
        );
        let reply: Value = serde_json::from_str(&line)?;
        if let Some(err) = reply["error"].as_str() {
            bail!("{err}")
        }
        if let Some(code) = reply["exit"].as_i64() {
            return Ok(code as i32);
        }
        if !wait {
            if let Some(id) = reply["id"].as_u64() {
                println!("{id}")
            } else if reply.is_array() {
                println!("{reply}")
            }
            return Ok(0);
        }
        reader.get_ref().set_read_timeout(None)?;
    }
}

fn request(args: Vec<String>, cwd: PathBuf) -> Result<UnixStream> {
    let path = PathBuf::from(env::var_os(ENV).context("请在本机新版 pico 终端中运行")?);
    let dir = directory();
    ensure!(
        path.parent() == Some(dir.as_path())
            && path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(pico_core::sessions::valid_id),
        "无效的控制地址"
    );
    local::private(&dir)?;
    let meta = path.symlink_metadata().context("原窗格已关闭或尚未恢复")?;
    ensure!(
        meta.file_type().is_socket()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "控制套接字权限不安全"
    );
    let mut socket = UnixStream::connect(path)?;
    ensure!(local::verified(&socket), "无法确认 pico 身份");
    let mut msg = serde_json::to_vec(&Wire {
        version: 1,
        cwd,
        args,
    })?;
    msg.push(b'\n');
    ensure!(msg.len() <= LIMIT, "请求超过 32 KiB");
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.write_all(&msg)?;
    Ok(socket)
}

// This connection is also the lease. The UI stops offering this route as
// soon as the foreground ssh command exits, even on an unclean disconnect.
pub(crate) fn register_ssh(link: &crate::transport::ssh_cli::Mux) -> Result<UnixStream> {
    let args = vec![
        "ssh-session".into(),
        link.id.clone(),
        link.term.into(),
        link.label.clone(),
    ];
    let mut socket = request(args, PathBuf::from("/"))?;
    let mut line = String::new();
    BufReader::new(&mut socket)
        .take(4096)
        .read_line(&mut line)?;
    let reply: Value = serde_json::from_str(&line)?;
    ensure!(
        reply["ok"] == true,
        "无法登记 SSH 会话 · {}",
        reply["error"]
    );
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn action(words: &[&str]) -> Result<Action> {
        parse(
            &words.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            Path::new("/tmp"),
        )
    }
    #[test]
    fn split_preserves_arguments_and_new_pane_fraction() {
        let Action::Open(o) = action(&[
            "split",
            "left",
            "--size",
            "40%",
            "--keep-focus",
            "--wait",
            "--cwd",
            "a b",
            "--",
            "echo",
            "a b",
            "$(pwd)",
            "--help",
        ])
        .unwrap() else {
            panic!()
        };
        let split = o.split.unwrap();
        assert!(split.vertical && split.before && o.keep_focus && o.wait);
        assert_eq!(o.argv, ["echo", "a b", "$(pwd)", "--help"]);
        assert_eq!(o.cwd, Path::new("/tmp/a b"));
        assert_eq!(split.size, 0.4);
    }
    #[test]
    fn only_implicit_shell_splits_inherit_a_live_ssh_login() {
        for (args, inherit) in [
            (&["split", "down"][..], true),
            (&["split", "--cwd", "/tmp"], false),
            (&["split", "--", "nvim"], false),
            (&["new-tab"], false),
        ] {
            let Action::Open(o) = action(args).unwrap() else {
                panic!()
            };
            assert_eq!(o.inherit_ssh, inherit);
        }
    }

    #[test]
    fn reject_invalid_pane_commands() {
        for args in [
            &["split", "--wait"][..],
            &["split", "--"],
            &["split", "--size", "101%"],
            &["split", "diagonal"],
            &["close"],
            &["new-tab", "--keep-focus"],
            &["focus", "-1"],
            &["split", "--", "bad\0name"],
        ] {
            assert!(action(args).is_err(), "{args:?}");
        }
        assert!(decode(b"{\"version\":2,\"cwd\":\"/tmp\",\"args\":[\"ls\"]}\n").is_err());
    }
}
