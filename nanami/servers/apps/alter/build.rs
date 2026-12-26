fn main() {
    println!("cargo:rustc-check-cfg=cfg(native_venus)");
    println!("cargo:rerun-if-env-changed=NANAMI_VENUS_NATIVE");
    if let Some(dir) = std::env::var_os("NANAMI_VENUS_NATIVE") {
        let dir = std::fs::canonicalize(dir).expect("native Venus archive directory");
        let archive = dir.join("libnanami_venus.a");
        assert!(archive.is_file(), "missing libnanami_venus.a");
        println!("cargo:rerun-if-changed={}", archive.display());
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rustc-link-lib=static=nanami_venus");
        println!("cargo:rustc-cfg=native_venus");
    }
}
