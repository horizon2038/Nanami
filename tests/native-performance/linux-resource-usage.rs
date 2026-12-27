//! Accounting must not silently require an additional Kernel operation.
#![allow(dead_code)]
type Word = usize;
const EINVAL: i32 = 22;
const EOPNOTSUPP: i32 = 95;
struct Runtime;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/resource_usage.rs"]
mod production;

#[test]
fn unavailable_cpu_accounting_is_explicit_and_invalid_selectors_are_rejected() {
    let mut runtime = Runtime;
    for who in [0, Word::MAX, u32::MAX as Word, 1, (1usize << 32) | 1] {
        assert_eq!(production::get(&mut runtime, 1, who, 1), Err(EOPNOTSUPP));
    }
    for who in [2, 5, (-2i32) as Word, (-2i32) as u32 as Word, (-3i32) as Word] {
        assert_eq!(production::get(&mut runtime, 1, who, 1), Err(EINVAL));
    }
}
