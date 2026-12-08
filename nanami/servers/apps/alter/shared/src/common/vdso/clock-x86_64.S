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
    test dword ptr [r8 + 0x10], 1
    jz 24f
    cmp dword ptr [r8 + 4], r9d
    jne 24f
    test dword ptr [r8], 0x2000
    jz 24f
    mov r10d, 8
21:
    mov eax, dword ptr [r8 + 0xf4]
    mov edx, dword ptr [r8 + 0xf0]
    cmp eax, dword ptr [r8 + 0xf4]
    je 22f
    dec r10d
    jnz 21b
    jmp 24f
22:
    test dword ptr [r8 + 0x10], 1
    jz 24f
    shl rax, 32
    or rax, rdx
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
