#[path = "../../foreign.rs"]
mod foreign;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(nanami_intel_mesa)");
    if foreign::link(
        "mesa/recipe.toml",
        &["nanami_anv", "nanami_hasvk"],
        "NANAMI_INTEL_MESA",
    ) {
        println!("cargo:rustc-cfg=nanami_intel_mesa");
        println!("cargo:rerun-if-env-changed=NANAMI_INTEL_RCS_PROBE");
        println!("cargo:rerun-if-env-changed=NANAMI_INTEL_RPS");
        if cfg!(feature = "graphics") && std::env::var_os("NANAMI_INTEL_RCS_PROBE").is_none() {
            println!("cargo:rustc-env=NANAMI_INTEL_RCS_PROBE=auto");
        }
    }
}
