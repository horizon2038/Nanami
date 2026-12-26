fn main() {
    println!("cargo:rustc-check-cfg=cfg(native_venus)");
    println!("cargo:rerun-if-env-changed=NANAMI_VENUS_NATIVE");
    if let Some(dir) = std::env::var_os("NANAMI_VENUS_NATIVE") {
        let dir = std::fs::canonicalize(dir).expect("native Venus archive directory");
        println!("cargo:rustc-link-search=native={}", dir.display());
        for name in ["nanami_venus_smoke", "nanami_venus"] {
            let archive = dir.join(format!("lib{name}.a"));
            assert!(archive.is_file(), "missing {}", archive.display());
            println!("cargo:rerun-if-changed={}", archive.display());
            println!("cargo:rustc-link-lib=static={name}");
        }
        println!("cargo:rustc-cfg=native_venus");
    }
}
