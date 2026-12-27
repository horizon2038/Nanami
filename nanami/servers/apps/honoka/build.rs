fn main() {
    println!("cargo:rustc-check-cfg=cfg(honoka_vulkan)");
    println!("cargo:rerun-if-env-changed=NANAMI_HONOKA_VULKAN_ICD");
    println!("cargo:rerun-if-env-changed=NANAMI_HONOKA_VULKAN_DRIVER");
    let icd = std::env::var("NANAMI_HONOKA_VULKAN_ICD").unwrap_or_default();
    let driver = std::env::var("NANAMI_HONOKA_VULKAN_DRIVER").unwrap_or_default();
    let renderer = match (driver.as_str(), icd.as_str()) {
        ("", "") if cfg!(feature = "graphics") => "gpu-service",
        ("" | "cpu", "") => return,
        ("gpu-service", "") => "gpu-service",
        ("", path) if path.starts_with('/') => path,
        _ => panic!("select an absolute renderer ICD, gpu-service or cpu"),
    };
    println!("cargo:rustc-env=NANAMI_HONOKA_RENDERER={renderer}");
    println!("cargo:rustc-cfg=honoka_vulkan");
}
