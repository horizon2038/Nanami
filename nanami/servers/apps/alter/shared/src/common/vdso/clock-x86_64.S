// SysV x86_64: int clock_gettime(int clock, struct timespec *result).
// Only caller-saved integer registers. No CPU/FPU state or cached time.
    endbr64
    cmp edi, 1
    je 20f
    cmp edi, 4
    je 20f
    cmp edi, 6
    je 20f
    cmp edi, 7
    je 20f
    cmp edi, 9
    jne 24f
20:
    mov r8, qword ptr [rip + 25f]
    test r8, r8
    jz 24f
    mov r9, qword ptr [rip + 26f]
    // The capability bits and period are in one immutable register.
    mov rax, qword ptr [r8]
    test eax, 0x2000
    jz 24f
    shr rax, 32
    cmp eax, r9d
    jne 24f
    mov r10d, 8
21:
    // Even an aligned HPET read can split in either order. Accept the
    // first sample only if both highs agree and the low did not wrap.
    // A low read before its high is then either in that high's interval
    // or reached again by the second low. A low read after its high is
    // already bracketed by the two highs.
    mov rax, qword ptr [r8 + 0xf0]
    mov rcx, qword ptr [r8 + 0xf0]
    cmp ecx, eax
    jb 23f
    xor rcx, rax
    shr rcx, 32
    jz 22f
23:
    dec r10d
    jnz 21b
    jmp 24f
22:
    // Installation requires a continuously running wide counter. Check
    // that it is still enabled before publishing the sample.
    test dword ptr [r8 + 0x10], 1
    jz 24f
    mul r9
    mov ecx, 1000000
    cmp rdx, rcx
    jae 24f
    div rcx
    xor edx, edx
    mov ecx, 1000000000
    div rcx
    mov qword ptr [rsi], rax
    mov qword ptr [rsi + 8], rdx
    xor eax, eax
    ret
24:
    // glibc propagates a vDSO error; it does not necessarily retry ENOSYS.
    // Keep the original RDI/RSI and execute the real Linux syscall here.
    mov eax, 228
    syscall
    ret
    .balign 8
25: .quad 0
26: .quad 0
