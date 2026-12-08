//! Section 11 requirement 10 for this crate: libsignal is the only source of
//! cryptography here, no code is unsafe, and every random byte comes from
//! libsodium.

use std::fs;
use std::path::{Path, PathBuf};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn source_files() -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = fs::read_to_string(&path).unwrap();
                out.push((path, text));
            }
        }
    }
    let mut out = Vec::new();
    walk(&crate_dir().join("src"), &mut out);
    assert!(!out.is_empty());
    out
}

/// Source lines with comments removed, so prose about a banned word is allowed.
fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .filter(|line| !line.trim().is_empty())
}

fn dependency_names(manifest: &str, table: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut inside = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == format!("[{table}]");
        } else if inside && !line.is_empty() && !line.starts_with('#') {
            let name = line.split(['=', ' ', '.']).next().unwrap();
            names.push(name.to_owned());
        }
    }
    names
}

#[test]
fn req_10_crate_forbids_unsafe_code_and_contains_none() {
    let lib = fs::read_to_string(crate_dir().join("src/lib.rs")).unwrap();
    let first_code_line = code_lines(&lib).next().unwrap();
    assert_eq!(
        first_code_line.trim(),
        "#![forbid(unsafe_code)]",
        "the crate must start by forbidding unsafe code"
    );

    for (path, text) in source_files() {
        for line in code_lines(&text) {
            let line = line.replace("forbid(unsafe_code)", "");
            assert!(!line.contains("unsafe"), "{}: {line}", path.display());
        }
    }
}

#[test]
fn req_10_libsignal_is_the_only_cryptographic_dependency() {
    let manifest = fs::read_to_string(crate_dir().join("Cargo.toml")).unwrap();

    // Everything this crate may link. `rand_core` and `async-trait` only supply
    // traits libsignal's interface is written in, `zeroize` wipes memory, and
    // `handoff-core` is where libsodium lives.
    let mut dependencies = dependency_names(&manifest, "dependencies");
    dependencies.sort();
    assert_eq!(
        dependencies,
        [
            "async-trait",
            "handoff-core",
            "libsignal-protocol",
            "rand_core",
            "thiserror",
            "zeroize"
        ]
    );
    assert_eq!(
        dependency_names(&manifest, "dev-dependencies"),
        ["serde_json"]
    );
}

#[test]
fn req_10_libsignal_is_pinned_to_one_released_tag_and_is_the_only_git_dependency() {
    let root = fs::read_to_string(crate_dir().join("../../Cargo.toml")).unwrap();
    let git_lines: Vec<&str> = root.lines().filter(|line| line.contains("git =")).collect();

    assert_eq!(git_lines.len(), 1, "{git_lines:?}");
    assert!(git_lines[0].starts_with("libsignal-protocol = "));
    assert!(git_lines[0].contains("https://github.com/signalapp/libsignal"));
    assert!(
        git_lines[0].contains("tag = \"v"),
        "pin a released tag, not a branch or a commit"
    );
}

#[test]
fn req_10_every_random_byte_comes_from_libsodium() {
    // The one RNG this crate may construct is the adapter over libsodium's
    // `randombytes_buf`. `KyberPreKeyRecord::generate` is banned because
    // libsignal reads the operating system's generator inside it.
    let banned = [
        "OsRng",
        "ThreadRng",
        "thread_rng",
        "StdRng",
        "SmallRng",
        "SysRng",
        "rand::rng(",
        "getrandom",
        "from_os_rng",
        "from_entropy",
        "KyberPreKeyRecord::generate",
    ];
    let mut constructions = 0;
    for (path, text) in source_files() {
        for line in code_lines(&text) {
            for word in banned {
                assert!(!line.contains(word), "{}: {line}", path.display());
            }
            constructions += line.matches("SodiumRng::new()").count();
        }
    }
    assert!(
        constructions > 0,
        "libsignal must be handed the libsodium-backed generator"
    );

    let rng = fs::read_to_string(crate_dir().join("src/rng.rs")).unwrap();
    assert!(rng.contains("handoff_core::sodium::random_bytes"));
}
