.text
.global checked_parked_call
checked_parked_call:
    push %rbx
    push %rbp
    push %r12
    push %r13
    push %r14
    push %r15
    push %r9
    mov %rdi, %rax
    mov %rsi, %rdi
    mov %rdx, %rsi
    mov %rcx, %rdx
    mov %r8, %r10
    mov $0x11223344, %ebx
    mov $0x22334455, %ebp
    mov $0x33445566, %r12d
    mov $0x44556677, %r13d
    mov $0x55667788, %r14d
    mov $0x66778899, %r15d
    mov $0x778899aa, %r8d
    mov $0x8899aabb, %r9d
    syscall
    mov (%rsp), %rcx
    mov %rax, 0(%rcx)
    mov %rbx, 8(%rcx)
    mov %rbp, 16(%rcx)
    mov %r12, 24(%rcx)
    mov %r13, 32(%rcx)
    mov %r14, 40(%rcx)
    mov %r15, 48(%rcx)
    mov %rdi, 56(%rcx)
    mov %rsi, 64(%rcx)
    mov %rdx, 72(%rcx)
    mov %r8, 80(%rcx)
    mov %r9, 88(%rcx)
    mov %r10, 96(%rcx)
    add $8, %rsp
    pop %r15
    pop %r14
    pop %r13
    pop %r12
    pop %rbp
    pop %rbx
    ret
.global saved_poll_restorer
saved_poll_restorer:
    mov $15, %eax
    syscall
    ud2
.section .note.GNU-stack,"",@progbits
