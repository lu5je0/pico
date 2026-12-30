use std::{env, path::PathBuf};

fn main() {
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let abi = env::var("CARGO_CFG_TARGET_ENV").unwrap();
    assert!(
        ((os == "linux" && abi == "gnu") || os == "macos")
            && matches!(arch.as_str(), "x86_64" | "aarch64"),
        "The bundled desktop libghostty targets glibc Linux and macOS on x86_64 and aarch64"
    );

    if os == "macos" {
        println!("cargo:rerun-if-changed=native/browser_macos.c");
        cc::Build::new()
            .file("native/browser_macos.c")
            .compile("pico_browser");
        println!("cargo:rerun-if-changed=native/window.m");
        println!("cargo:rerun-if-changed=native/notifications.m");
        cc::Build::new()
            .file("native/window.m")
            .file("native/notifications.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("pico_window");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=UserNotifications");
    }
    let desktop = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let ghostty = desktop.join("../third_party/ghostty");
    let include = ghostty.join("include");
    let lib = if os == "macos" {
        ghostty.join("macos-universal")
    } else {
        ghostty.join(format!("{arch}-linux-gnu"))
    };
    let archive = lib.join("libghostty-vt.a");
    assert!(
        archive.is_file(),
        "Missing {}. Run bash desktop/native/rebuild-ghostty.sh at the repository root (macOS: bash desktop/native/ghostty-macos.sh)",
        archive.display()
    );

    println!("cargo:rerun-if-changed=native/local_server.c");
    println!("cargo:rerun-if-changed=../server/src");
    println!("cargo:rerun-if-changed=../shared/clipboard.h");
    println!("cargo:rerun-if-changed=../shared/kitty_image.h");
    println!("cargo:rerun-if-changed=../shared/image_pixels.h");
    println!("cargo:rerun-if-changed=../shared/terminal_cells.h");
    println!("cargo:rerun-if-changed=../shared/terminal_metadata.h");
    println!("cargo:rerun-if-changed=../shared/multiple_cursors.h");
    println!("cargo:rerun-if-changed=native/vt.c");
    println!("cargo:rerun-if-changed=native/browser.inc");
    println!("cargo:rerun-if-changed={}", include.display());
    println!("cargo:rerun-if-changed={}", archive.display());
    // GPUI dlopens the Vulkan loader. A NixOS build has no /usr/lib
    // to fall back on when launched outside the development shell.
    println!("cargo:rerun-if-env-changed=PAWSSH_RUNPATH");
    if let Ok(path) = env::var("PAWSSH_RUNPATH") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{path}");
    }
    cc::Build::new()
        .opt_level(2)
        .file("native/vt.c")
        .file("native/local_server.c")
        .include(include)
        .define("GHOSTTY_STATIC", None)
        .std("c11")
        .compile("paw_vt");
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=ghostty-vt");
    println!("cargo:rustc-link-lib=m");
}
