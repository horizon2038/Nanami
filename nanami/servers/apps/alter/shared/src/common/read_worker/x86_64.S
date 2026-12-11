.section .text.nanami_read_worker,"ax",@progbits
.balign 16
.global nanami_read_worker_start
nanami_read_worker_start:
    and rsp, -16
    sub rsp, 64
    lea rbx, [rip + nanami_read_worker_config]
    mov qword ptr [rsp], 0                 # last descriptor sequence
    mov rdi, {os_port}
    mov r9, {create}
    mov r10, 23
    mov r12, 1
    mov edx, 7
    call .Lread_rpc_checked
    mov rdi, {os_port}
    mov r9, {connect}
    mov r10, 22
    mov r12, [rbx]
    mov r13, [rbx + 8]
    mov r14, [rbx + 16]
    mov edx, 11
    call .Lread_rpc_checked
    cmp r10, [rbx + 48]
    jne .Lread_exit
    mov rdi, {os_port}
    mov r9, {connect}
    mov r10, 24
    mov r12, [rbx + 24]
    mov r13, [rbx + 32]
    mov r14, [rbx + 40]
    mov edx, 11
    call .Lread_rpc_checked
    cmp r10, [rbx + 56]
    jne .Lread_exit
    mov rdi, {provider_port}
    mov r9, {open}
    mov r10, [rbx + 48]
    mov r12, [rbx + 64]
    xor r13d, r13d
    xor r14d, r14d
    mov edx, 7
    call .Lread_rpc_checked
    test r10, r10
    jz .Lread_exit
    cmp r12, [rbx + 64]
    jne .Lread_exit
    mov [rsp + 16], r10                   # immutable channel token
    mov [rsp + 24], r12                   # negotiated window size
    mov rdi, {root_port}
    mov r9, {hello}
    mov r13, 23
    xor r14d, r14d
    mov edx, 11
    call .Lread_rpc_checked
    test r10, r10
    jz .Lread_exit
    test r10, 4095
    jnz .Lread_exit
    cmp r12, 2                            # mailbox protocol version
    jne .Lread_exit
    mov rbp, r10
    mov qword ptr [rsp + 48], 0            # asynchronous read support
    mov rdi, {os_port}
    mov r9, {create}
    mov r10, {async_notify_slot}
    mov r12, 1
    mov edx, 7
    call .Lread_rpc_checked
    mov rdi, {provider_port}
    mov r9, {attach_notify}
    mov r10, [rsp + 16]
    mov r12, {async_notify_slot}
    xor r13d, r13d
    xor r14d, r14d
    mov edx, 11
    call .Lread_rpc_transport
    mov eax, {unsupported}
    cmp r9, rax
    je .Lread_descriptor
    mov eax, {unknown_request}
    cmp r9, rax
    je .Lread_descriptor
    test r9, r9
    jnz .Lread_exit
    mov qword ptr [rsp + 48], 1
    jmp .Lread_descriptor
.Lread_wait:
    mov rax, {kernel_call}
    mov rdi, {wake_port}
    mov esi, {wait}
    syscall
    test rdi, rdi
    jz .Lread_exit
.Lread_descriptor:
    # x86 TSO supplies acquire ordering for the published sequence load.
    # Only Root writes this mailbox; DONE's reply fences each reuse.
    mov rax, [rbp]
    cmp rax, [rsp]
    je .Lread_wait
    jb .Lread_exit
    mov [rsp], rax
    mov qword ptr [rsp + 8], 0             # completed bytes
    mov qword ptr [rsp + 40], 0            # last returned identity
    mov rax, [rbp + {bytes_offset}]
    test rax, rax
    jz .Lread_bad_piece
    mov rcx, [rbp + {window_offset}]
    test rcx, 4095
    jnz .Lread_bad_piece
    add rax, rcx
    jc .Lread_bad_piece
    cmp rax, [rsp + 24]
    ja .Lread_bad_piece
    mov rax, [rbp + {bytes_offset}]
    mov rcx, [rbp + {source_offset}]
    test rcx, rcx
    js .Lread_bad_piece
    add rcx, rax
    jc .Lread_bad_piece
    js .Lread_bad_piece
    cmp qword ptr [rbp + {grant_offset}], 0
    je .Lread_bad_piece
    mov rax, [rbp + {identity_offset}]
    shr rax, 32
    jz .Lread_bad_piece
.Lread_piece:
    cmp qword ptr [rsp + 48], 0
    je .Lread_blocking
    mov r9, {submit}
    jmp .Lread_arguments
.Lread_blocking:
    mov r9, {read}
.Lread_arguments:
    mov rdi, {provider_port}
    mov r10, [rsp + 16]
    mov r12, [rbp + {grant_offset}]
    mov r13, [rbp + {source_offset}]
    add r13, [rsp + 8]
    mov r14, [rbp + {window_offset}]
    add r14, [rsp + 8]
    shl r14, 32                           # output offset in provider window
    mov rax, [rbp + {bytes_offset}]
    sub rax, [rsp + 8]
    or r14, rax                           # requested remaining bytes
    mov edx, 11
    cmp r9, {submit}
    je .Lread_submit
    call .Lread_rpc_transport
    jmp .Lread_result
.Lread_submit:
    call .Lread_rpc_transport
    mov eax, {unsupported}
    cmp r9, rax
    je .Lread_blocking
    test r9, r9
    jnz .Lread_complete
    test r10, r10
    jz .Lread_bad_piece
    cmp r12, 1
    ja .Lread_bad_piece
    mov [rsp + 56], r10                   # outstanding VFS ticket
    test r12, r12
    jnz .Lread_collect
.Lread_wait_result:
    mov rax, {kernel_call}
    mov rdi, {async_notify_port}
    mov esi, {wait}
    syscall
    test rdi, rdi
    jz .Lread_exit
.Lread_collect:
    mov rdi, {provider_port}
    mov r9, {collect}
    mov r10, [rsp + 16]
    mov r12, [rsp + 56]
    xor r13d, r13d
    xor r14d, r14d
    mov edx, 11
    call .Lread_rpc_transport
    mov eax, {pending}
    cmp r9, rax
    je .Lread_wait_result
.Lread_result:
    test r9, r9
    jnz .Lread_complete
    mov [rsp + 40], r12
    test r10, r10
    jz .Lread_bad_piece
    mov rax, [rbp + {bytes_offset}]
    sub rax, [rsp + 8]
    cmp r10, rax
    ja .Lread_bad_piece
    cmp r12, [rbp + {identity_offset}]
    jne .Lread_bad_piece
    add [rsp + 8], r10
    mov rax, [rsp + 8]
    cmp rax, [rbp + {bytes_offset}]
    jb .Lread_piece
    xor r9d, r9d
    jmp .Lread_complete
.Lread_bad_piece:
    mov r9, {fatal}
.Lread_complete:
    mov r12, r9                           # completion status
    mov rdi, {root_port}
    mov r9, {done}
    mov r10, [rsp]
    mov r13, [rsp + 8]
    mov r14, [rsp + 40]
    mov edx, 11
    call .Lread_rpc_checked
    test r12, r12
    jnz .Lread_exit
    cmp r10, 1
    ja .Lread_exit
    test r10, r10
    jnz .Lread_descriptor
    jmp .Lread_wait
.Lread_rpc_checked:
    call .Lread_rpc_transport
    test r9, r9
    jnz .Lread_exit
    ret
.Lread_rpc_transport:
    mov rax, {kernel_call}
    mov esi, {call}
    syscall
    test rdi, rdi
    jz .Lread_exit
    test edx, 0x6000
    jnz .Lread_exit
    and edx, 0x1fe
    cmp edx, 6
    jb .Lread_exit
    ret
.Lread_exit:
    mov rax, {kernel_call}
    mov rdi, {os_port}
    mov esi, {call}
    mov edx, 7
    mov r9, {exit}
    mov r10, 1
    xor r12d, r12d
    syscall
    ud2
.balign 8
.global nanami_read_worker_config
nanami_read_worker_config:
    .zero 72
.global nanami_read_worker_end
nanami_read_worker_end:
