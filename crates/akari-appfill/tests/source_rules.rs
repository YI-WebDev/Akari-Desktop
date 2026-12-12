//! Rules about the source itself (docs/APP-FILL.md §0.3, §13.3): the product
//! and its tests never synthesise input, and the library has no way to log.

use std::path::{Path, PathBuf};

/// Rust sources, and the C# of the .NET test app (not its build output).
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read the source folder") {
        let path = entry.expect("folder entry").path();
        if path.file_name().is_some_and(|n| n == "bin" || n == "obj") {
            continue;
        }
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs" || e == "cs") {
            out.push(path);
        }
    }
}

fn sources(folder: &str) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    rust_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join(folder), &mut files);
    assert!(!files.is_empty(), "no sources under {folder}");
    files.into_iter().map(|p| (p.clone(), std::fs::read_to_string(&p).expect("read a source file"))).collect()
}

#[test]
fn no_synthetic_input_anywhere() {
    // Written in two halves so this file does not match itself.
    let banned = [["Send", "Input"], ["keybd", "_event"], ["mouse", "_event"], ["AttachThread", "Input"]];
    for folder in ["src", "tests"] {
        for (path, text) in sources(folder) {
            for parts in banned {
                let word = parts.concat();
                assert!(!text.contains(&word), "{} mentions {word}", path.display());
            }
        }
    }
}

#[test]
fn the_library_cannot_log() {
    // No logging crate is a dependency, and nothing prints: a value can only
    // leave through the return values, which are checked elsewhere.
    let banned = [
        ["print", "ln!"],
        ["print", "!("],
        ["dbg", "!("],
        [" log", "::"],
        ["(log", "::"],
        ["tracing", "::"],
        ["OutputDebug", "String"],
    ];
    for (path, text) in sources("src") {
        for parts in banned {
            let word = parts.concat();
            assert!(!text.contains(&word), "{} uses {word}", path.display());
        }
    }
}

#[test]
fn the_library_does_not_depend_on_tauri_or_the_network() {
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).expect("read Cargo.toml");
    // Dependency lines and `windows` feature lines start with the name.
    for banned in
        ["tauri", "reqwest", "hyper", "ureq", "log ", "tracing", "\"Win32_Networking", "\"Win32_NetworkManagement"]
    {
        let used = manifest.lines().any(|line| line.trim_start().starts_with(banned));
        assert!(!used, "Cargo.toml depends on {banned}");
    }
}
