// Runs in the guest's address space with its own capability root. No stack,
// heap, TLS, or user pointers. The kernel writes the remainder of the fault
// context into an IPC frame with no guest mapping.
.section .text.nanami_fault_peer,"ax",@progbits
.balign 16
.global nanami_fault_peer_start
nanami_fault_peer_start:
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
    cmp r9, {invalid_call}
    jne .Lpeer_return
    // Rust supplies (syscall number, result) pairs in the RX page.
    // Zero ends the table. Never dereference a guest-controlled pointer.
    lea rbx, [rip + .Lpeer_values]
.Lpeer_next:
    mov rax, [rbx]
    test rax, rax
    jz .Lpeer_return
    cmp r12, rax
    je .Lpeer_value
    add rbx, 16
    jmp .Lpeer_next
.Lpeer_value:
    mov r9, [rbx + 8]
    inc rbp
    mov esi, {reply_receive}
    mov edx, 3
    jmp .Lpeer_wait
.Lpeer_return:
    // Hand back before touching the guest context or executing any effects.
    // The controller stops this PCB and cancels the call without replying.
    mov rax, {kernel_call}
    mov rdi, {callback}
    mov esi, {call}
    mov edx, 7
    mov r9, {hand_back}
    mov r10, rbp
    lea r12, [rip + .Lpeer_start]
    syscall
    ud2
.balign 8
.Lpeer_values:
.global nanami_fault_peer_end
nanami_fault_peer_end:
.previous
