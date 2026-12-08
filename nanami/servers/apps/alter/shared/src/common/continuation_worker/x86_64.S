.section .text.nanami_continuation,"ax",@progbits
.balign 16
.global nanami_continuation_start
nanami_continuation_start:
    and rsp, -16
    lea rbx, [rip + nanami_continuation_config]
    mov rdi, {os_port}
    mov r9, {create}
    mov r10, 23
    mov r12, 1
    mov edx, 7
    call .Lcontinuation_rpc
    mov rdi, {os_port}
    mov r9, {connect}
    mov r10, 22
    mov r12, [rbx]
    mov r13, [rbx + 8]
    mov r14, [rbx + 16]
    mov edx, 11
    call .Lcontinuation_rpc
    mov rdi, {service_port}
    mov r9, [rbx + 24]
    mov r10, 23
    mov edx, 5
    call .Lcontinuation_rpc
.Lcontinuation_wait:
    mov rax, {kernel_call}
    mov rdi, {wake_port}
    mov esi, {wait}
    syscall
    test rdi, rdi
    jz .Lcontinuation_exit
.Lcontinuation_work:
    mov rdi, {service_port}
    mov r9, [rbx + 32]
    mov edx, 3
    call .Lcontinuation_rpc
    test r12, r12
    jnz .Lcontinuation_exit
    test r10, r10
    jnz .Lcontinuation_work
    jmp .Lcontinuation_wait
.Lcontinuation_rpc:
    mov rax, {kernel_call}
    mov esi, {call}
    syscall
    test rdi, rdi
    jz .Lcontinuation_exit
    test edx, 0x6000
    jnz .Lcontinuation_exit
    and edx, 0x1fe
    cmp edx, 6
    jb .Lcontinuation_exit
    test r9, r9
    jnz .Lcontinuation_exit
    ret
.Lcontinuation_exit:
    mov rax, {kernel_call}
    mov rdi, {os_port}
    mov esi, {call}
    mov edx, 7
    mov r9, {exit}
    xor r10d, r10d
    xor r12d, r12d
    syscall
    ud2
.balign 8
.global nanami_continuation_config
nanami_continuation_config:
    .zero 40
.global nanami_continuation_end
nanami_continuation_end:
