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
    jne .Lpeer_return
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
.Lpeer_return:
    // The original guest fault is still pending. No effect has been applied.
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
