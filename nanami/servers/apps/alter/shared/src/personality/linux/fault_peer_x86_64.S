// Only the A9N transport lives here. No return address or stack state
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
.previous
