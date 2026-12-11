use std::process::Command;

fn main() {
    // The commit this binary was built from, so Diagnostics can show it and a
    // bug report can name the exact build. A tarball or a machine without git
    // reports "unknown" rather than a value that looks real.
    println!("cargo:rerun-if-changed=../.git/HEAD");
    let sha = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|sha| !sha.is_empty() && sha.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=MOVIE_PARTY_GIT_SHA={sha}");

    tauri_build::build();
}
