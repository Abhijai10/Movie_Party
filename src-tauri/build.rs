use std::process::Command;
mod build_qualification;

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
    let reviewed_source = if let Ok(expected) = std::env::var("MP_RELEASE_SOURCE_SHA") {
        assert!(
            expected.len() == 40 && source == expected,
            "release source mismatch: expected exact reviewed commit"
        );
        assert_eq!(
            git_output(&["status", "--porcelain", "--untracked-files=normal"]).as_deref(),
            Some(""),
            "release build refuses dirty tracked or nonignored untracked source"
        );
        watch_exact_release_source();
        true
    } else {
        false
    };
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

    // A source SHA is not proof of the release profile. The additive marker
    // lets the package inspectors distinguish a real tracked-clean, optimized
    // default-route release from a debug or developer-only transport build,
    // even when they share the same commit/version/protocol.
    let qualification = build_qualification::marker(build_qualification::Inputs {
        source: &source,
        version: &version,
        profile: &std::env::var("PROFILE").unwrap_or_default(),
        opt_level: &std::env::var("OPT_LEVEL").unwrap_or_default(),
        debug: &std::env::var("DEBUG").unwrap_or_default(),
        debug_assertions: std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some(),
        target_os: &std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default(),
        developer_transport: std::env::var_os("CARGO_FEATURE_W2_WINDOWS_NATIVE_CANDIDATE")
            .is_some(),
        reviewed_source,
    });
    println!("cargo:rustc-env=MOVIE_PARTY_BUILD_QUALIFICATION={qualification}");

    // The same typed request boundary is used by macOS and the explicitly
    // opted-in Windows native candidate. The default Windows path remains
    // unchanged until static dependency and actual native verification.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/media/direct/macos_http.c");
        cc::Build::new()
            .file("src/media/direct/macos_http.c")
            .warnings(true)
            .compile("movieparty_direct_http");
        println!("cargo:rustc-link-lib=curl");
    }
    if std::env::var_os("CARGO_FEATURE_W2_WINDOWS_NATIVE_CANDIDATE").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
    {
        windows_native_candidate();
    }
    tauri_build::build();
}

/// Deliberately developer-only until a real reviewed Windows library and
/// product acceptance exist. No runtime library discovery or default feature
/// activation, and an ordinary release build cannot use this candidate.
fn windows_native_candidate() {
    use sha2::{Digest, Sha256};
    use std::{collections::BTreeSet, fs, path::Path};
    for name in [
        "MP_W2_WINDOWS_CURL_ROOT",
        "MP_W2_WINDOWS_CURL_LIB_SHA256",
        "MP_RELEASE_SOURCE_SHA",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    println!("cargo:rerun-if-changed=../scripts/release/windows-native-curl-pin.json");
    println!("cargo:rerun-if-changed=src/media/direct/macos_http.c");
    assert_eq!(
        std::env::var("CARGO_CFG_TARGET_ARCH").as_deref(),
        Ok("x86_64"),
        "native Windows candidate requires the assessed AMD64 target"
    );
    assert_eq!(
        std::env::var("CARGO_CFG_TARGET_ENV").as_deref(),
        Ok("msvc"),
        "native Windows candidate requires MSVC"
    );
    assert!(
        matches!(
            std::env::var("HOST").as_deref(),
            Ok("aarch64-pc-windows-msvc" | "x86_64-pc-windows-msvc")
        ),
        "native Windows candidate requires actual Windows SDK/compiler"
    );
    assert!(
        std::env::var_os("MP_RELEASE_SOURCE_SHA").is_none()
            && std::env::var("PROFILE").as_deref() == Ok("debug"),
        "unaccepted Windows transport is not a release candidate"
    );
    assert!(
        !std::env::var("CARGO_CFG_TARGET_FEATURE")
            .unwrap_or_default()
            .split(',')
            .any(|f| f == "crt-static"),
        "the reviewed static libcurl uses the dynamic MSVC CRT"
    );
    let pin: serde_json::Value = serde_json::from_str(include_str!(
        "../scripts/release/windows-native-curl-pin.json"
    ))
    .expect("read reviewed Windows curl provenance");
    assert_eq!(pin["version"], "8.24.0");
    assert_eq!(pin["releaseEnabled"], false);
    assert!(
        pin["artifactSHA256"].is_null(),
        "a promoted release artifact requires separate build-contract review"
    );
    let root = std::path::PathBuf::from(
        std::env::var_os("MP_W2_WINDOWS_CURL_ROOT")
            .expect("provide the explicit reviewed local static libcurl prefix"),
    );
    assert!(root.is_absolute(), "an absolute local prefix is required");
    fn require_plain(path: &Path, directory: bool) {
        let meta = fs::symlink_metadata(path).expect("inspect exact Windows curl input");
        assert!(
            !meta.file_type().is_symlink() && meta.is_dir() == directory,
            "unexpected Windows curl input type"
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            assert_eq!(
                meta.file_attributes() & 0x400,
                0,
                "Windows curl prefix must not contain a reparse point"
            );
        }
        if !directory {
            assert!(meta.is_file(), "Windows curl input must be a regular file");
        }
    }
    require_plain(&root, true);
    let include = root.join("include");
    let header_dir = include.join("curl");
    let libdir = root.join("lib");
    for dir in [&include, &header_dir, &libdir] {
        require_plain(dir, true);
    }
    let headers = pin["headers"].as_object().expect("pinned header inventory");
    let observed: BTreeSet<String> = fs::read_dir(&header_dir)
        .expect("read explicit curl headers")
        .map(|item| {
            item.expect("read header entry")
                .file_name()
                .into_string()
                .expect("header name is UTF-8")
        })
        .collect();
    let expected: BTreeSet<String> = headers.keys().cloned().collect();
    assert_eq!(
        observed, expected,
        "unexpected native curl header inventory"
    );
    for (name, entry) in headers {
        let file = header_dir.join(name);
        require_plain(&file, false);
        let bytes = fs::read(&file).expect("read exact public curl header");
        assert_eq!(Some(bytes.len() as u64), entry["bytes"].as_u64());
        assert_eq!(
            format!("{:x}", Sha256::digest(&bytes)),
            entry["sha256"].as_str().expect("pinned header digest")
        );
        println!("cargo:rerun-if-changed={}", file.display());
    }
    let lib = libdir.join("libcurl.lib");
    require_plain(&lib, false);
    let expected_lib = std::env::var("MP_W2_WINDOWS_CURL_LIB_SHA256")
        .expect("provide the reviewed candidate build receipt's library SHA256");
    assert!(
        expected_lib.len() == 64 && expected_lib.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Windows curl candidate digest"
    );
    assert!(
        fs::metadata(&lib).expect("static curl archive size").len() <= 64 * 1024 * 1024,
        "static curl archive exceeds the candidate size bound"
    );
    let bytes = fs::read(&lib).expect("read explicit static curl archive");
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        expected_lib.to_ascii_lowercase(),
        "static Windows curl digest differs from the reviewed candidate"
    );
    assert!(
        bytes.starts_with(b"!<arch>\n"),
        "expected COFF static archive"
    );
    println!("cargo:rerun-if-changed={}", lib.display());
    cc::Build::new()
        .file("src/media/direct/macos_http.c")
        .include(&include)
        .define("CURL_STATICLIB", None)
        .define("MP_WINDOWS_MINIMAL_CURL", None)
        .define("WIN32_LEAN_AND_MEAN", None)
        .define("_WIN32_WINNT", "0x0A00")
        .flag("/std:c11")
        .static_crt(false)
        .warnings(true)
        .warnings_into_errors(true)
        .compile("movieparty_direct_http");
    println!("cargo:rustc-link-search=native={}", libdir.display());
    println!("cargo:rustc-link-lib=static=libcurl");
    // These are the system libs explicitly selected by the pinned upstream
    // Schannel-only CMake profile; no additional third-party runtime DLL.
    for name in ["bcrypt", "crypt32", "secur32", "ws2_32", "iphlpapi"] {
        println!("cargo:rustc-link-lib={name}");
    }
}

/// Cargo may reuse the build script's output when another tracked source file
/// changes. Explicit release builds must revalidate the clean-source claim as
/// part of that incremental compilation, rather than retaining a stale marker.
/// Developer builds keep their existing narrow watchers.
fn watch_exact_release_source() {
    let top = git_output(&["rev-parse", "--show-toplevel"]).expect("release source root");
    let root = std::path::Path::new(&top);
    let index = git_output(&["rev-parse", "--git-path", "index"]).expect("release source index");
    println!("cargo:rerun-if-changed={index}");
    let tracked = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--cached"])
        .output()
        .expect("enumerate exact release source");
    assert!(tracked.status.success(), "enumerate exact release source");
    let mut count = 0;
    for raw in tracked
        .stdout
        .split(|&byte| byte == 0)
        .filter(|p| !p.is_empty())
    {
        let entry = std::str::from_utf8(raw).expect("UTF-8 release source path");
        let rel = std::path::Path::new(entry);
        assert!(
            rel.components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
                && !entry.contains(['\r', '\n']),
            "invalid tracked release source path"
        );
        println!("cargo:rerun-if-changed={}", root.join(rel).display());
        count += 1;
    }
    assert!(count > 0, "empty tracked release source");
    // Detect new nonignored source/assets below the actual input trees. Avoid
    // watching the entire repository or src-tauri wholesale (targets/caches).
    // Fresh stage validation separately rejects nonignored untracked files
    // anywhere in the source tree before any new archive becomes visible.
    for name in [
        "src",
        "public",
        "src-tauri/src",
        "src-tauri/mobile-web",
        "src-tauri/icons",
        "src-tauri/capabilities",
        "src-tauri/third-party",
        "extension",
        "safari",
        "scripts/release",
    ] {
        let dir = root.join(name);
        if dir.is_dir() {
            println!("cargo:rerun-if-changed={}", dir.display());
        }
    }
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
