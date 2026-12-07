.text
.global arena_clone_wait
arena_clone_wait:
    push %r12
    mov %rsi, %r12
    mov %rdi, %rsi
    mov $0x111, %edi
    xor %edx, %edx
    xor %r10d, %r10d
    xor %r8d, %r8d
    mov $56, %eax
    syscall
    test %rax, %rax
    jne 2f
1:
    cmpq $0, (%r12)
    jne 3f
    mov %r12, %rdi
    mov $128, %esi
    xor %edx, %edx
    xor %r10d, %r10d
    mov $202, %eax
    syscall
    jmp 1b
2:
    pop %r12
    ret
3:
    xor %edi, %edi
    mov $60, %eax
    syscall
    ud2
