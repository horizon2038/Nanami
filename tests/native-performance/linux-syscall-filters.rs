//! Exercise the production instruction verifier, evaluator and task lifetimes.
extern crate alloc;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/syscall_filters.rs"]
mod filters;
use filters::*;

fn ins(code: u16, k: u32) -> Instruction {
    Instruction {
        code,
        k,
        ..Instruction::default()
    }
}

fn check(offset: u32, expected: u32, action: u32) -> Vec<Instruction> {
    vec![
        ins(0x20, offset),
        Instruction {
            jf: 1,
            ..ins(0x15, expected)
        },
        ins(6, action),
        ins(6, ALLOW),
    ]
}

#[test]
fn reads_only_the_declared_syscall_record() {
    let args = [0x12345678_abcdef00, 1, 2, 3, 4, 0x10203040_50607080];
    let ip = 0x01234567_89abcdef;
    let nr = 317;
    for (word, expected) in [
        nr as u32, ARCH, 0x89abcdef, 0x01234567, 0xabcdef00, 0x12345678, 1, 0, 2, 0, 3, 0, 4, 0,
        0x50607080, 0x10203040,
    ]
    .into_iter()
    .enumerate()
    {
        let mut filters = Filters::new();
        filters
            .install(2, check(word as u32 * 4, expected, ERRNO | 7))
            .unwrap();
        assert_eq!(filters.evaluate(2, nr, ip, &args), ERRNO | 7);
        assert_eq!(filters.evaluate(3, nr, ip, &args), ALLOW);
    }
}

#[test]
fn invalid_program_cannot_replace_a_working_filter() {
    let mut f = Filters::new();
    f.install(2, check(0, 39, ERRNO | 1)).unwrap();
    for code in [
        vec![],
        vec![ins(0x20, 4)],
        vec![ins(5, u32::MAX), ins(6, ALLOW)],
        vec![ins(0x20, 64), ins(6, ALLOW)],
        vec![ins(0x20, 2), ins(6, ALLOW)],
        vec![ins(2, 16), ins(6, ALLOW)],
        vec![ins(0x60, 0), ins(6, ALLOW)],
        vec![ins(0x34, 0), ins(6, ALLOW)],
        vec![ins(0x64, 32), ins(6, ALLOW)],
        vec![ins(0xffff, 0), ins(6, ALLOW)],
        vec![ins(6, ALLOW); MAX_INSNS + 1],
        vec![
            Instruction {
                jt: 1,
                ..ins(0x15, 0)
            },
            ins(2, 0),
            ins(0x60, 0),
            ins(6, ALLOW),
        ],
    ] {
        assert_eq!(f.install(2, code), Err(Error::Invalid));
    }
    assert_eq!(
        f.install(2, vec![ins(6, 0x7fc00000)]),
        Err(Error::Unsupported)
    );
    assert_eq!(f.evaluate(2, 39, 0, &[0; 6]), ERRNO | 1);
    assert_eq!(f.evaluate(2, 41, 0, &[0; 6]), ALLOW);
}

#[test]
fn shared_prefix_is_immutable_through_fork_stack_and_exit() {
    let mut f = Filters::new();
    f.install(1, check(0, 39, ERRNO | 1)).unwrap();
    f.inherit(1, 2);
    f.install(2, check(0, 39, ERRNO | 9)).unwrap();
    assert!(f.can_sync(2, 1));
    assert!(!f.can_sync(1, 2));
    assert_eq!(f.evaluate(1, 39, 0, &[0; 6]), ERRNO | 1);
    assert_eq!(f.evaluate(2, 39, 0, &[0; 6]), ERRNO | 9);
    f.install(1, check(0, 39, TRAP | 19)).unwrap();
    assert!(!f.can_sync(2, 1));
    f.install(1, vec![ins(6, ERRNO | 22)]).unwrap();
    assert_eq!(f.evaluate(1, 39, 0, &[0; 6]), TRAP | 19);
    f.inherit(1, 3);
    f.install(3, vec![ins(6, KILL_PROCESS)]).unwrap();
    assert_eq!(f.evaluate(3, 39, 0, &[0; 6]), KILL_PROCESS);
    f.remove(1);
    assert!(!f.active(1));
    assert_eq!(f.evaluate(1, 39, 0, &[0; 6]), ALLOW);
    assert_eq!(f.evaluate(2, 39, 0, &[0; 6]), ERRNO | 9);
}

#[test]
fn alu_and_scratch_are_per_entry_and_bounded() {
    let mut f = Filters::new();
    f.install(
        1,
        vec![
            ins(0x20, 16),
            ins(2, 0),
            ins(0x61, 0),
            ins(0, 42),
            ins(0x3c, 0),
            Instruction {
                jf: 1,
                ..ins(0x15, 7)
            },
            ins(6, ALLOW),
            ins(6, ERRNO | 1),
        ],
    )
    .unwrap();
    assert_eq!(f.evaluate(1, 2, 0, &[6; 6]), ALLOW);
    assert_eq!(f.evaluate(1, 2, 0, &[7; 6]), ERRNO | 1);
    assert_eq!(f.evaluate(1, 2, 0, &[0; 6]), KILL_PROCESS);
    for _ in 0..7 {
        f.install(2, vec![ins(6, ALLOW); MAX_INSNS]).unwrap();
    }
    assert_eq!(
        f.install(2, vec![ins(6, ALLOW); MAX_INSNS]),
        Err(Error::TooLong)
    );
}
