//! Embeds Memory Lane's icon in the Windows executable, so Explorer, the Start menu and
//! shortcuts show it. The window and taskbar icon is set at run time
//! (`main.rs`). Both come from `assets/icon`, drawn by `tools/icon/make_icon.py`.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/memory-lane.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon/memory-lane.ico");
    if let Err(e) = res.compile() {
        // On Windows a missing resource compiler is a real failure. Elsewhere it is a
        // cross-target check (clippy --target x86_64-pc-windows-msvc), which needs no icon.
        if cfg!(windows) {
            panic!("could not embed the app icon: {e}");
        }
        println!("cargo:warning=app icon not embedded: {e}");
    }
}
