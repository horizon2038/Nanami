macro_rules! shared_stage {
    ($runtime:ident, $phase:ident, $work:expr) => {{
        #[cfg(feature = "syscall-scope")]
        {
            let before = crate::common::scope_shared::sample($runtime);
            let result = $work;
            crate::common::scope_shared::record($runtime, before,
                crate::common::scope_shared::SharedPhase::$phase);
            result
        }
        #[cfg(not(feature = "syscall-scope"))]
        { $work }
    }};
}
