fn main() {
    println!("cargo:rustc-check-cfg=cfg(honoka_vulkan)");
    println!("cargo:rerun-if-env-changed=NANAMI_HONOKA_VULKAN_ICD");
    if let Ok(icd) = std::env::var("NANAMI_HONOKA_VULKAN_ICD") {
        if !icd.is_empty() {
            assert!(icd.starts_with('/'), "expected an absolute renderer ICD path");
            println!("cargo:rustc-cfg=honoka_vulkan");
        }
    }
}
