#[path = "../../foreign.rs"]
mod foreign;

fn main() {
    foreign::link(
        "native/recipe.toml",
        &["nanami_venus_smoke", "nanami_venus"],
        "NANAMI_VENUS_NATIVE",
    );
}
