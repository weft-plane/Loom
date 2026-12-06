//! Builds the web UI when it is missing, so `cargo install --git ... loom-server` produces a
//! binary with the UI inside. It only runs `npm` when `ui/dist/index.html` does not exist yet,
//! and never fails the build: without Node the binary still works, it just has no web UI.
//! Set `LOOM_SKIP_UI_BUILD=1` to skip it.

use std::{path::Path, process::Command};

fn npm(ui: &Path, args: &[&str]) -> bool {
    let program = if cfg!(windows) { "npm.cmd" } else { "npm" };
    Command::new(program).args(args).current_dir(ui).status().map(|s| s.success()).unwrap_or(false)
}

/// Give the Windows executable the Loom icon (and a name in the file's properties). Never fails the build.
fn windows_icon() {
    println!("cargo:rerun-if-changed=assets/loom.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/loom.ico")
        .set("ProductName", "Loom")
        .set("FileDescription", "Loom: a control plane for agent context");
    if let Err(e) = res.compile() {
        println!("cargo:warning=could not add the Windows icon: {e}");
    }
}

fn main() {
    windows_icon();
    println!("cargo:rerun-if-env-changed=LOOM_SKIP_UI_BUILD");
    println!("cargo:rerun-if-changed=../../ui/dist/index.html");

    let ui = Path::new("../../ui");
    if ui.join("dist/index.html").exists() || !ui.join("package.json").exists() {
        return;
    }
    if std::env::var_os("LOOM_SKIP_UI_BUILD").is_some() {
        println!("cargo:warning=LOOM_SKIP_UI_BUILD is set: building without the web UI");
        return;
    }
    let installed = if ui.join("package-lock.json").exists() { npm(ui, &["ci"]) } else { npm(ui, &["install"]) };
    if installed && npm(ui, &["run", "build"]) {
        return;
    }
    println!(
        "cargo:warning=could not build the web UI (is Node.js installed?). Loom will run without it; \
         run `npm install && npm run build` in ui/ and rebuild to add it."
    );
}
