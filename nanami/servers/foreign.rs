//! Cargo bridge for components with freestanding C libraries. The component
//! declares its own inputs and outputs. Cargo still links the final server.
use std::env;
use std::path::Path;
use std::process::Command;

pub fn link(recipe: &str, libraries: &[&str], manual: &str) -> bool {
    println!("cargo:rerun-if-env-changed={manual}");
    if env::var_os("CARGO_FEATURE_GRAPHICS").is_some() {
        assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").unwrap(), "x86_64");
        for name in [
            "NANAMI_BUILD_BACKEND",
            "NANAMI_BUILD_IMAGE",
            "NANAMI_BUILD_CACHE",
            "CARGO_NET_OFFLINE",
        ] {
            println!("cargo:rerun-if-env-changed={name}");
        }
        let runner = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../xtask/foreign.py");
        let status = Command::new("python3")
            .arg("-B")
            .arg(runner)
            .args(["--cargo", recipe])
            .status()
            .expect("run component build with Python 3.11 or newer");
        assert!(status.success(), "could not build {recipe}");
    } else if let Some(dir) = env::var_os(manual) {
        // Keep explicit local builds usable for driver and ABI experiments.
        let dir = std::fs::canonicalize(dir).expect("native archive directory");
        println!("cargo:rustc-link-search=native={}", dir.display());
        for name in libraries {
            let file = dir.join(format!("lib{name}.a"));
            assert!(file.is_file(), "missing {}", file.display());
            println!("cargo:rerun-if-changed={}", file.display());
        }
    } else {
        return false;
    }
    for name in libraries {
        println!("cargo:rustc-link-lib=static={name}");
    }
    true
}
