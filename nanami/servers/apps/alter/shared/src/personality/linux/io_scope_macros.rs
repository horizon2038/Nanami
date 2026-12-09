// The normal build evaluates only the original expression. Apply ? AFTER an
// expression stage. @body is ONLY for a function's final expression: a diagnostic
// closure records its early returns before completing that complete body.
// Never nest stages from this same ledger.
macro_rules! io_stage {
    ($runtime:ident, $phase:ident, $work:expr) => {{
        #[cfg(feature = "syscall-scope")]
        {
            let before = crate::common::scope_io::sample($runtime);
            let output = $work;
            crate::common::scope_io::record($runtime, before,
                crate::common::scope_io::IoPhase::$phase);
            output
        }
        #[cfg(not(feature = "syscall-scope"))]
        { $work }
    }};
    ($runtime:ident, @body $phase:expr, $work:expr) => {{
        #[cfg(feature = "syscall-scope")]
        {
            let phase = $phase;
            let before = crate::common::scope_io::sample($runtime);
            let output = (|| $work)();
            crate::common::scope_io::record($runtime, before, phase);
            output
        }
        #[cfg(not(feature = "syscall-scope"))]
        { $work }
    }};
}
