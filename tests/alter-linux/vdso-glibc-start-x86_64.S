.text
.global _start
_start:
    xor %ebp, %ebp
    mov %rdx, %r9
    pop %rsi
    mov %rsp, %rdx
    and $-16, %rsp
    push %rax
    push %rsp
    xor %r8d, %r8d
    xor %ecx, %ecx
    lea test_main(%rip), %rdi
    call __libc_start_main@PLT
    ud2
.section .note.GNU-stack,"",@progbits
