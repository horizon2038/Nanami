// SysV x86_64: int clock_gettime(int clock, struct timespec *result).
// Only caller-saved integer registers. No CPU/FPU state or cached time.
    endbr64
    xor r11d, r11d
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
    test edi, edi
    je 32f
    cmp edi, 5
    je 32f
    cmp edi, 8
    jne 24f
32:
    mov r11d, 1
    jmp 33f
30: // time(time_t *optional)
    endbr64
    mov r11d, 2
    jmp 33f
31: // gettimeofday(struct timeval *result, struct timezone *zone)
    endbr64
    mov r11d, 3
    test rsi, rsi
    jnz 24f
    test rdi, rdi
    jz 24f
33:
    cmp qword ptr [rip + 38f], -1
    je 24f
20:
    mov r8, qword ptr [rip + 49f]
    test r8, r8
    jz 51f
    // Same origin and checked conversion as GuestClock. No CPU state
    // is shared or updated by this image. On failure use the syscall.
    lfence
    rdtsc
    lfence
    shl rdx, 32
    or rax, rdx
    sub rax, qword ptr [rip + 47f]
    jc 24f
    mov ecx, 1000000000
    mul rcx
    cmp rdx, r8
    jae 24f
    div r8
    add rax, qword ptr [rip + 48f]
    jc 24f
    jmp 50f
51:
    mov r8, qword ptr [rip + 25f]
    test r8, r8
    jz 24f
    mov r9, qword ptr [rip + 26f]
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
    jz 22f
    shr rcx, 32
    // Matching highs and a strictly advancing low witness a live clock.
    // Installation validated the immutable width and period against the
    // continuous source. No other device register is needed in this case.
    jz 43f
23:
    dec r10d
    jnz 21b
    jmp 24f
22:
    // Equal samples can be a slow tick or a stopped counter. Revalidate
    // the source and enable bit before accepting a stationary sample.
    mov rcx, qword ptr [r8]
    test ecx, 0x2000
    jz 24f
    shr rcx, 32
    cmp ecx, r9d
    jne 24f
    test dword ptr [r8 + 0x10], 1
    jz 24f
43:
    mul r9
    mov ecx, 1000000
    cmp rdx, rcx
    jae 24f
    div rcx
50:
    test r11d, r11d
    jz 34f
    // Subtract the exact nanosecond origin before splitting seconds.
    sub rax, qword ptr [rip + 39f]
    jc 24f
34:
    xor edx, edx
    mov ecx, 1000000000
    div rcx
    test r11d, r11d
    jz 35f
    add rax, qword ptr [rip + 38f]
    jc 24f
    cmp r11d, 2
    je 36f
    ja 37f
35:
    mov qword ptr [rsi], rax
    mov qword ptr [rsi + 8], rdx
    xor eax, eax
    ret
36:
    test rdi, rdi
    jz 40f
    mov qword ptr [rdi], rax
40:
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
    // Preserve both input registers for the original system call.
    cmp r11d, 2
    je 41f
    ja 42f
    mov eax, 228
    syscall
    ret
41:
    mov eax, 201
    syscall
    ret
42:
    mov eax, 96
    syscall
    ret
44: // clock_getres(clockid_t, struct timespec *optional)
    endbr64
    // Same IDs as sys_clock_getres. JA also rejects negative IDs.
    cmp edi, 9
    ja 45f
    // This image requires a continuous source in nanosecond units.
    // Querying its advertised resolution needs no counter sample.
    xor eax, eax
    test rsi, rsi
    jz 46f
    mov qword ptr [rsi], rax
    mov qword ptr [rsi + 8], 1
46:
    ret
45:
    mov eax, 229
    syscall
    ret
    .balign 8
47: .quad 0 // TSC reference
48: .quad 0 // reference in nanoseconds
49: .quad 0 // TSC Hz, zero for HPET
38: .quad 0
39: .quad 0
25: .quad 0
26: .quad 0
