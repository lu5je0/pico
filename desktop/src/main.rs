mod app;
mod config;
#[cfg(target_os = "linux")]
mod instance;
mod keys;
mod terminal;
mod transport;

use app::{First, Icons, open};
use gpui::Application;
use std::borrow::Cow;

fn main() {
    if transport::askpass() {
        return;
    }
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(app::mac_ime::HELPER)) {
        if let Err(e) = app::mac_ime::run_helper() {
            eprintln!("pico · {e:#}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("ssh")) {
        match transport::ssh_cli::run(std::env::args_os().skip(2).collect()) {
            Ok(status) => std::process::exit(status),
            Err(error) => {
                eprintln!("pico ssh · {error:#}");
                std::process::exit(255);
            }
        }
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--local-server")) {
        if let Err(e) = transport::local_cli() {
            eprintln!("pico · {e:#}");
            std::process::exit(1);
        }
        return;
    }
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some("ls" | "split" | "new-tab" | "focus" | "close")
    ) {
        match transport::control::run(std::env::args().skip(1).collect()) {
            Ok(status) => std::process::exit(status),
            Err(e) => {
                eprintln!("pico · {e:#}");
                std::process::exit(1);
            }
        }
    }
    let mut args = std::env::args().skip(1);
    let mut separate = false;
    let mut profile = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--new-instance" => separate = true,
            "--connect" if profile.is_none() => {
                profile = args.next().filter(|s| !s.is_empty());
                if profile.is_none() {
                    eprintln!("--connect 需要服务器名称");
                    std::process::exit(2);
                }
            }
            "--version" | "-V" => {
                println!("pico {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!(
                    "pico [--new-instance] [--connect NAME] [--version | --help]\npico --local-server list [--json] | resume ID | stop PREFIX | stop --all\n配置目录 {}\n服务器 {}\n会话状态 {}\n标签状态 {}\n窗口状态 {}",
                    config::directory().display(),
                    config::servers_path().display(),
                    config::state_path().display(),
                    config::tab_state_path().display(),
                    config::window_state_path().display()
                );
                println!(
                    "\n{}\n\n{}",
                    transport::ssh_cli::HELP,
                    transport::control::HELP
                );
                return;
            }
            s => {
                eprintln!("未知参数 {s}");
                std::process::exit(2)
            }
        }
    }
    #[cfg(target_os = "linux")]
    if gpui::guess_compositor() != "Wayland" {
        eprintln!("pico · Linux 图形界面需要 Wayland 会话，请检查 WAYLAND_DISPLAY");
        std::process::exit(1);
    }
    let cwd = std::env::current_dir().ok();
    // Finder launches bundles at /, whereas the CLI should keep its cwd.
    #[cfg(target_os = "macos")]
    let cwd =
        cwd.filter(|path| path != std::path::Path::new("/") || std::env::var_os("TERM").is_some());
    #[cfg(target_os = "linux")]
    let listener = if separate {
        None
    } else {
        use instance::{Request, Startup};
        let request = match &profile {
            Some(name) => Request::Connect(name.clone()),
            None => Request::Local(cwd.clone()),
        };
        match instance::start(request) {
            Startup::Forwarded => return,
            Startup::Primary(socket) => Some(socket),
            Startup::Standalone => None,
        }
    };
    #[cfg(not(target_os = "linux"))]
    let _ = separate;
    let first = profile.map_or(First::Local(cwd), First::Ssh);
    #[cfg(target_os = "macos")]
    app::mac::prepare();
    Application::new().with_assets(Icons).run(move |cx| {
        if let Err(e) = cx.text_system().add_fonts(
            (0..pico_raster::STYLES)
                .map(|i| Cow::Borrowed(pico_raster::bundled(i)))
                .collect(),
        ) {
            eprintln!("无法加载内置字体 · {e}");
        }
        terminal::OpenSessions::init(cx);
        #[cfg(target_os = "macos")]
        app::mac::install_menu(cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        open(first, None, cx);
        #[cfg(target_os = "linux")]
        if let Some(listener) = listener
            && let Ok(requests) = instance::listen(listener)
        {
            cx.spawn(async move |cx| {
                while let Ok(request) = requests.recv().await {
                    let first = match request {
                        instance::Request::Local(cwd) => First::Local(cwd),
                        instance::Request::Connect(name) => First::Ssh(name),
                    };
                    if cx
                        .update(|cx| {
                            open(first, None, cx);
                            cx.activate(true);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.activate(true)
    })
}
