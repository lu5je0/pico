mod app;
mod config;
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
    let mut args = std::env::args().skip(1);
    let first = match args.next().as_deref() {
        None => First::Local(std::env::current_dir().ok()),
        Some("--connect") => First::Ssh(args.next().expect("--connect 需要服务器名称")),
        Some("--version" | "-V") => {
            println!("pico {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some("--help" | "-h") => {
            println!(
                "pico [--connect NAME | --version]\n配置目录 {}",
                config::directory().display()
            );
            return;
        }
        Some(s) => {
            eprintln!("未知参数 {s}");
            std::process::exit(2)
        }
    };
    Application::new().with_assets(Icons).run(move |cx| {
        if let Err(e) = cx
            .text_system()
            .add_fonts(vec![Cow::Borrowed(include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../shared/assets/JetBrainsMonoNLNerdFontMono-Regular.ttf"
            )))])
        {
            eprintln!("无法加载内置字体 · {e}");
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        open(first, cx);
        cx.activate(true)
    })
}
