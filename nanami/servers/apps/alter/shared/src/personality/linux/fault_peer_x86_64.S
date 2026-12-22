// A9N transport and stackless identity replies. No return address or stack state
// survives a guest resume. The supervisor snapshot is in the RX page.
.section .utd.entry,"ax",@progbits
.global _start
_start:
.Lpeer_start:
    xor ebp, ebp
    mov esi, {receive}
    mov edx, 1
.Lpeer_wait:
    mov rax, {kernel_call}
    mov rdi, {port}
    syscall
    test rdi, rdi
    jz .Lpeer_return
    cmp r9, 5
    jne .Lmemory
    and edx, 0x1fe
    cmp edx, 26
    jb .Lpeer_return
    // Both images can answer these calls from the RX page alone.
    cmp r12, {getpid}
    je .Ltgid
    cmp r12, {gettid}
    je .Ltid
    lea rax, [r12 - {first_id}]
    cmp rax, {last_id}
    ja .Lother
    lea r9, [rip + .Lpeer_start + {ids}]
    mov r9, [r9 + rax * 8]
    cmp r9, -1
    je .Lpeer_return
    jmp .Lreply
.Ltid:
    mov r9, [rip + .Lpeer_start + {tid}]
    jmp .Lreply
.Ltgid:
    mov r9, [rip + .Lpeer_start + {tgid}]
.Lreply:
    inc rbp
    mov esi, {reply_receive}
    mov edx, 3
    jmp .Lpeer_wait

.Lother:
    // A shared receiver has neither an IPC frame nor a stack mapped.
    // Keep the original syscall number in r12 across the range check.
    cmp qword ptr [rip + .Lpeer_start + {private}], 1
    jne .Lpeer_return
    lea rsp, [rip + .Lpeer_start + {stack}]
    lea rdi, [rip + .Lpeer_start + {state}]
    mov rsi, r12
    lea rdx, [rip + .Lpeer_start + {buffer}]
    call {dispatch}
    cmp rax, -1
    je .Lpeer_return
    mov r9, rax
    jmp .Lreply
.Lmemory:
    // Only user data faults on a not-present leaf. No guest stack, TLS,
    // PID or capability number is consulted. Leave protection faults alone.
    cmp r9, 1
    jne .Lpeer_return
    and r13, -3
    cmp r13, 4
    jne .Lpeer_return
    and r12, -4096
    jz .Lpeer_return
    cmp r12, [rip + .Lpeer_start + {vm_page}]
    jne .Lpeer_return
    mov r10, r12
    mov r9d, {vm_fault}
    mov rax, {kernel_call}
    mov rdi, {pager}
    mov esi, {call}
    mov edx, 5
    syscall
    test rdi, rdi
    jz .Lpeer_return
    test r9, r9
    jnz .Lpeer_return
    cmp r10, 1
    jne .Lpeer_return
    // Zero-length continuation preserves all guest registers.
    mov esi, {reply_receive}
    mov edx, 1
    jmp .Lpeer_wait
.Lpeer_return:
    // The original guest fault is still pending.
    mov rax, {kernel_call}
    mov rdi, {callback}
    mov esi, {call}
    mov edx, 7
    mov r9, {hand_back}
    mov r10, rbp
    lea r12, [rip + .Lpeer_start]
    syscall
    ud2
.previous
