//! Headless access to the local server. No GPUI window or SSH connection.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

const USAGE: &str =
    "pico --local-server list [--json] | attach ID | resume ID | stop PREFIX | stop --all | serve";

pub fn local_cli() -> Result<()> {
    let args: Vec<_> = env::args().skip(2).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["serve"] => serve(false),
        ["serve", "--notify"] => serve(true),
        ["list" | "ls", "--json"] => {
            let rows = discover_local()?;
            println!("{}", serde_json::json!({"version":1,"sessions":rows}));
            Ok(())
        }
        ["list" | "ls"] => {
            print!(
                "{}",
                control(b"I")?.unwrap_or_else(|| "ID\tPID\tSTATE\tROWS\tCOLS\n".to_owned())
            );
            Ok(())
        }
        ["stop", "--all"] => {
            control(b"X")?;
            Ok(())
        }
        ["stop", prefix] => {
            ensure!(
                (8..=32).contains(&prefix.len())
                    && prefix
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
                "请输入 8–32 位小写十六进制会话 ID"
            );
            control(format!("T{prefix}").as_bytes())?.context("本地服务未启动")?;
            Ok(())
        }
        [verb @ ("attach" | "resume"), id] => bridge(id, *verb == "resume"),
        ["--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}

static RESIZE: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static WAKE: AtomicI32 = AtomicI32::new(-1);
extern "C" fn signal(sig: libc::c_int) {
    if sig == libc::SIGWINCH {
        RESIZE.store(true, Ordering::Relaxed)
    } else {
        STOP.store(true, Ordering::Relaxed)
    }
    // A signal between the flag check and poll must also wake the bridge.
    let fd = WAKE.load(Ordering::Relaxed);
    if fd >= 0 {
        unsafe {
            #[cfg(target_os = "linux")]
            let errno = libc::__errno_location();
            #[cfg(target_os = "macos")]
            let errno = libc::__error();
            let saved = *errno;
            libc::write(fd, 1u64.to_ne_bytes().as_ptr().cast(), 8);
            *errno = saved;
        }
    }
}

struct Raw(libc::termios);
impl Drop for Raw {
    fn drop(&mut self) {
        WAKE.store(-1, Ordering::Relaxed);
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
    }
}
fn raw_mode(wake: &File) -> io::Result<Raw> {
    unsafe {
        let mut raw = std::mem::zeroed();
        if libc::tcgetattr(0, &mut raw) < 0 {
            return Err(io::Error::last_os_error());
        }
        let guard = Raw(raw);
        WAKE.store(wake.as_raw_fd(), Ordering::Relaxed);
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = signal as *const () as libc::sighandler_t;
        libc::sigemptyset(&mut sa.sa_mask);
        for sig in [libc::SIGWINCH, libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            if libc::sigaction(sig, &sa, std::ptr::null_mut()) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        libc::cfmakeraw(&mut raw);
        if libc::tcsetattr(0, libc::TCSANOW, &raw) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(guard)
    }
}
fn size() -> io::Result<libc::winsize> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(0, libc::TIOCGWINSZ, &mut ws) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if ws.ws_col == 0 {
        ws.ws_col = 80;
    }
    if ws.ws_row == 0 {
        ws.ws_row = 24;
    }
    Ok(ws)
}
fn bridge(id: &str, resume: bool) -> Result<()> {
    let (signal, mut wake) = super::super::linux::wake_pair()?;
    let _mode = raw_mode(&signal).context("需要一个交互式终端")?;
    let viewport = env::var_os("PAWSSH_VIEWPORT").is_some_and(|s| s == "1");
    let Attachment { mut socket, .. } =
        attach(id, resume, Some(&env::current_dir()?), &size()?, viewport)?;
    let mut data = [0u8; BLOCK + 1];
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut io = [
        libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: wake.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    while !STOP.load(Ordering::Relaxed) {
        if RESIZE.swap(false, Ordering::Relaxed) {
            data[0] = b'W';
            data[1..9].copy_from_slice(&encode(&size()?));
            send(&mut socket, &data[..9])?;
        }
        if unsafe { libc::poll(io.as_mut_ptr(), io.len() as _, -1) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.into());
        }
        if io[2].revents != 0 {
            let _ = wake.read(&mut data);
            continue;
        }
        if io[1].revents != 0 {
            let n = socket.read(&mut data)?;
            if n == 0 {
                break;
            }
            output.write_all(&data[..n])?;
            output.flush()?;
        }
        if io[0].revents != 0 {
            let n = input.read(&mut data[1..])?;
            if n == 0 {
                break;
            }
            data[0] = b'D';
            send(&mut socket, &data[..=n])?;
        }
    }
    Ok(())
}
