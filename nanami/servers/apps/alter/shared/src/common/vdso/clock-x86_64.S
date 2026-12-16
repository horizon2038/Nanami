// SysV x86_64: int clock_gettime(int clock, struct timespec *result).
// Only caller-saved integer registers. No CPU/FPU state or cached time.
    endbr64
    // R11 is zero for monotonic clocks, otherwise the fallback syscall.
    xor r11d, r11d
    test rsi, rsi
    jz 24f
    cmp edi, 1
    je 20f
    cmp edi, 4
    je 20f
    cmp edi, 6
    je 20f
    cmp edi, 7
    je 20f
    cmp edi, 9
    je 20f
    mov r11d, 228
    test edi, edi
    jz 20f
    cmp edi, 5
    je 20f
    cmp edi, 8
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
    test r11d, r11d
    jz 32f
    // Anchor ticks are nanoseconds. A missing anchor or counter regression
    // must reach the real syscall with both original arguments intact.
    cmp qword ptr [rip + 33f], -1
    je 24f
    sub rax, qword ptr [rip + 33f]
    jc 24f
32:
    xor edx, edx
    mov ecx, 1000000000
    div rcx
    test r11d, r11d
    jz 34f
    add rax, qword ptr [rip + 35f]
    jc 24f
    cmp r11d, 201
    je 36f
    cmp r11d, 96
    je 37f
34:
    mov qword ptr [rsi], rax
    mov qword ptr [rsi + 8], rdx
    xor eax, eax
    ret
36:
    test rdi, rdi
    jz 38f
    mov qword ptr [rdi], rax
38:
    ret
37:
    mov qword ptr [rdi], rax
    mov eax, edx
    xor edx, edx
    mov ecx, 1000
    div ecx
    mov qword ptr [rdi + 8], rax
    xor eax, eax
    ret
24:
    cmp r11d, 96
    je 39f
    cmp r11d, 201
    je 39f
    // glibc propagates a vDSO error; it does not necessarily retry ENOSYS.
    // Keep the original RDI/RSI and execute the real Linux syscall here.
    mov eax, 228
    syscall
    ret
39:
    mov eax, r11d
    syscall
    ret
    .balign 8
25: .quad 0
26: .quad 0
35: .quad 0
33: .quad -1
30:
    // int gettimeofday(struct timeval *tv, struct timezone *tz)
    endbr64
    mov r11d, 96
    test rsi, rsi
    jnz 39b
    test rdi, rdi
    jz 39b
    jmp 20b
31:
    // time_t time(time_t *optional)
    endbr64
    mov r11d, 201
    jmp 20b
