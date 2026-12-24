use std::process::Command;

fn main() {
    // Record the *full* source and a stable binary marker for package
    // inspection, while retaining the short Diagnostics display. A worktree's
    // .git is a file, so watch the actual Git HEAD/ref rather than assuming
    // ../.git/HEAD. Exact release staging passes an expected full SHA and
    // must fail on mismatch or a dirty tracked source.
    println!("cargo:rerun-if-env-changed=MP_RELEASE_SOURCE_SHA");
    for git_path in ["HEAD", "packed-refs"] {
        if let Some(path) = git_output(&["rev-parse", "--git-path", git_path]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = git_output(&["symbolic-ref", "-q", "HEAD"]) {
        if let Some(path) = git_output(&["rev-parse", "--git-path", &reference]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let source = git_output(&["rev-parse", "--verify", "HEAD"])
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap_or_else(|| "unknown".to_owned());
    if let Ok(expected) = std::env::var("MP_RELEASE_SOURCE_SHA") {
        assert!(
            expected.len() == 40 && source == expected,
            "release source mismatch: expected exact reviewed commit"
        );
        assert_eq!(
            git_output(&["status", "--porcelain", "--untracked-files=no"]).as_deref(),
            Some(""),
            "release build refuses a dirty tracked source"
        );
    }
    let short = source.get(..12).unwrap_or(&source);
    println!("cargo:rustc-env=MOVIE_PARTY_GIT_SHA={short}");
    println!("cargo:rustc-env=MOVIE_PARTY_FULL_GIT_SHA={source}");
    println!("cargo:rerun-if-changed=src/lib.rs");
    let main =
        std::fs::read_to_string("src/lib.rs").expect("read authoritative protocol constants");
    let version = std::env::var("CARGO_PKG_VERSION").expect("crate version");
    let protocol_major = protocol_constant(&main, "PROTOCOL_MAJOR");
    let protocol_minor = protocol_constant(&main, "PROTOCOL_MINOR");
    println!("cargo:rustc-env=MOVIE_PARTY_BUILD_IDENTITY=MP_BUILD_IDENTITY_V1|{source}|{version}|{protocol_major}.{protocol_minor}|");

    // Use the platform's existing TLS-capable HTTP library. The typed bridge
    // compiles only for macOS; the reviewed Windows command transport stays
    // available until its native client is independently verified.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/media/direct/macos_http.c");
        cc::Build::new()
            .file("src/media/direct/macos_http.c")
            .warnings(true)
            .compile("movieparty_direct_http");
        println!("cargo:rustc-link-lib=curl");
    }
    tauri_build::build();
}

fn git_output(args: &[&str]) -> Option<String> {
    Command::new("git")
        .args(args)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn protocol_constant(source: &str, key: &str) -> u16 {
    let prefix = format!("pub const {key}: u16 = ");
    source
        .lines()
        .find_map(|line| line.trim().strip_prefix(&prefix))
        .and_then(|value| value.trim_end_matches(';').parse::<u16>().ok())
        .unwrap_or_else(|| panic!("missing authoritative {key}"))
}
