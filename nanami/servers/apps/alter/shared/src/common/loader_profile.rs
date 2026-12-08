//! Diagnostic-only inclusive local-counter stages; never CPU-time accounting.
#[inline]
pub(crate) fn stage<T>(name: &str, bytes: usize, work: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "none")]
    if option_env!("NANAMI_LOADER_STAGES") == Some("1") && bytes >= 256 * 1024 {
        let before = nanami_runtime::diagnostics::local_stamp();
        let result = work();
        let after = nanami_runtime::diagnostics::local_stamp();
        if let Some(ticks) = nanami_runtime::diagnostics::elapsed(before, after) {
            nanami_runtime::println!(
                "[loader.stage] name={} bytes={} ticks={}",
                name,
                bytes,
                ticks
            );
        }
        return result;
    }
    let _ = (name, bytes);
    work()
}
