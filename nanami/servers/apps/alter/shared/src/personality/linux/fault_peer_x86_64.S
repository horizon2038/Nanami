// A9N transport and stackless identity replies. No return address or stack state
// survives a guest resume. The supervisor snapshot is in the RX page.
.section .utd.entry,"ax",@progbits
.global _start
_start:
.Lpeer_start:
    xor ebp, ebp
    mov esi, {receive}
    mov edx, 1
    cmp qword ptr [rip + .Lpeer_start + {tid}], 0
    jne .Lthread_wait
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
    lea rsp, [rip + .Lpeer_start + {stack}]
    lea rdi, [rip + .Lpeer_start + {state}]
    mov rsi, r12
    lea rdx, [rip + .Lpeer_start + {buffer}]
    call {dispatch}
    cmp rax, -1
    je .Lpeer_return
    mov r9, rax
    inc rbp
    mov esi, {reply_receive}
    mov edx, 3
    jmp .Lpeer_wait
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

// A sibling may run at any time. Use only IPC registers and constants
// from our own RX page. No call, push, guest pointers or IPC frame loads.
.Lthread_wait:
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
    cmp r12, {getpid}
    je .Ltgid
    cmp r12, {gettid}
    je .Ltid
    sub r12, {first_id}
    cmp r12, {last_id}
    ja .Lpeer_return
    lea rax, [rip + .Lpeer_start + {ids}]
    mov r9, [rax + r12 * 8]
    cmp r9, -1
    je .Lpeer_return
    jmp .Lthread_reply
.Ltid:
    mov r9, [rip + .Lpeer_start + {tid}]
    jmp .Lthread_reply
.Ltgid:
    mov r9, [rip + .Lpeer_start + {tgid}]
.Lthread_reply:
    inc rbp
    mov esi, {reply_receive}
    mov edx, 3
    jmp .Lthread_wait
.previous
