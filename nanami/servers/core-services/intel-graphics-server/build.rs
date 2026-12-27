use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(nanami_intel_mesa)");
    println!("cargo:rerun-if-env-changed=NANAMI_INTEL_MESA");
    let Some(directory) = env::var_os("NANAMI_INTEL_MESA") else {
        return;
    };
    let directory = PathBuf::from(directory);
    assert!(directory.is_absolute(), "use an absolute directory for the native Intel drivers");
    println!("cargo:rustc-link-search=native={}", directory.display());
    for driver in ["nanami_anv", "nanami_hasvk"] {
        let archive = directory.join(format!("lib{driver}.a"));
        assert!(archive.is_file(), "build the native Intel ICDs first ({driver} missing)");
        println!("cargo:rerun-if-changed={}", archive.display());
        println!("cargo:rustc-link-lib=static={driver}");
    }
    println!("cargo:rustc-cfg=nanami_intel_mesa");
    if env::var_os("CARGO_FEATURE_GUEST_OBSERVER").is_some() {
        println!("cargo:rerun-if-env-changed=NANAMI_VENUS_NATIVE");
        let codec = PathBuf::from(env::var_os("NANAMI_VENUS_NATIVE").expect("build the native Venus test codec"));
        assert!(codec.is_absolute());
        println!("cargo:rustc-link-search=native={}", codec.display());
        for name in ["nanami_venus_smoke", "nanami_venus"] {
            let archive = codec.join(format!("lib{name}.a"));
            assert!(archive.is_file(), "missing {}", archive.display());
            println!("cargo:rerun-if-changed={}", archive.display());
            println!("cargo:rustc-link-lib=static={name}");
        }
    }
}
