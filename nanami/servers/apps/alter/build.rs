fn main() {
    println!("cargo:rustc-check-cfg=cfg(native_venus)");
    println!("cargo:rerun-if-env-changed=NANAMI_VENUS_NATIVE");
    if cfg!(feature = "graphics") || std::env::var_os("NANAMI_VENUS_NATIVE").is_some() {
        println!("cargo:rustc-cfg=native_venus");
    }
}
