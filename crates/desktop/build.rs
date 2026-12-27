//! Compiles the Swift layer into a static library on macOS.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() != "macos" {
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../native/macos");
    println!("cargo:rerun-if-changed={}", root.display());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64".to_string(),
        a => a.to_string(),
    };
    let mut sources: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "swift"))
        .collect();
    sources.sort();
    let status = Command::new("swiftc")
        .args(["-emit-library", "-static", "-O", "-wmo", "-parse-as-library", "-swift-version", "5"])
        .args(["-module-name", "TabDisplayMac", "-target", &format!("{arch}-apple-macosx14.0")])
        .arg("-import-objc-header")
        .arg(root.join("CGVirtualDisplay.h"))
        .arg("-o")
        .arg(out.join("libTabDisplayMac.a"))
        .args(&sources)
        .status()
        .expect("swiftc not found; install Xcode or its command line tools");
    assert!(status.success(), "the Swift layer failed to compile");

    let sdk = Command::new("xcrun").args(["--show-sdk-path"]).output().unwrap().stdout;
    let sdk = String::from_utf8(sdk).unwrap();
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-search=native={}/usr/lib/swift", sdk.trim());
    println!("cargo:rustc-link-lib=static=TabDisplayMac");
    for f in ["AppKit", "CoreGraphics", "CoreMedia", "CoreVideo", "Foundation", "ScreenCaptureKit", "VideoToolbox"] {
        println!("cargo:rustc-link-lib=framework={f}");
    }
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
