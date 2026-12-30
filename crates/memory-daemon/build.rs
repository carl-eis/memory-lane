//! Embeds Memory Lane's icon in the Windows executable, so Explorer and the list of programs
//! that start at login show it.

fn main() {
    println!("cargo:rerun-if-changed=../memory-lane/assets/icon/memory-lane.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../memory-lane/assets/icon/memory-lane.ico");
    if let Err(e) = res.compile() {
        // On Windows a missing resource compiler is a real failure. Elsewhere it is a
        // cross-target check (clippy --target x86_64-pc-windows-msvc), which needs no icon.
        if cfg!(windows) {
            panic!("could not embed the app icon: {e}");
        }
        println!("cargo:warning=app icon not embedded: {e}");
    }
}
