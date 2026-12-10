// Include locally so standalone production-source harnesses also compile.
// The ordinary build expands directly to the original expression, not a
// wrapper closure or a copied Runtime/view. Apply `?` AFTER the macro so an
// error is measured before propagation. Never nest measured leaf stages.
macro_rules! mmap_stage {
    ($runtime:ident, @phase $phase:expr, $work:expr) => {{
        #[cfg(feature = "syscall-scope")]
        {
            let phase = $phase;
            let before = crate::common::scope_mmap::sample($runtime);
            let output = $work;
            crate::common::scope_mmap::record($runtime, before, phase);
            output
        }
        #[cfg(not(feature = "syscall-scope"))]
        { $work }
    }};
    ($runtime:ident, $phase:ident, $work:expr) => {{
        #[cfg(feature = "syscall-scope")]
        {
            let before = crate::common::scope_mmap::sample($runtime);
            let output = $work;
            crate::common::scope_mmap::record($runtime, before,
                crate::common::scope_mmap::MmapPhase::$phase);
            output
        }
        #[cfg(not(feature = "syscall-scope"))]
        { $work }
    }};
}
