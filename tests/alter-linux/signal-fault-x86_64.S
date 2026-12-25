# Check the Linux x86-64 SIGSEGV ucontext for two recoverable page faults.
.text
.global test_main
test_main:
    mov $13, %eax
    mov $11, %edi
    lea action(%rip), %rsi
    xor %edx, %edx
    mov $8, %r10d
    syscall
    test %rax, %rax
    jne failed
    mov $0x57c, %edi
read_fault:
    mov (%rdi), %eax
after_read:
    cmpb $1, stage(%rip)
    jne failed
write_fault:
    movl $1, (%rdi)
after_write:
    cmpb $2, stage(%rip)
    jne failed
    xor %eax, %eax
    ret
failed:
    mov $73, %eax
    ret

handler:
    # REG_RIP, REG_ERR, REG_TRAPNO and REG_CR2 in uc_mcontext.gregs.
    mov 168(%rdx), %rax
    lea failed(%rip), %rcx
    mov %rcx, 168(%rdx)
    cmp $11, %edi
    jne done
    cmpq $0x57c, 16(%rsi)
    jne done
    cmpq $0x57c, 216(%rdx)
    jne done
    cmpq $14, 200(%rdx)
    jne done
    mov 192(%rdx), %ecx
    and $6, %ecx
    cmpb $0, stage(%rip)
    jne check_write
    cmp $4, %ecx
    jne done
    lea read_fault(%rip), %rcx
    cmp %rcx, %rax
    jne done
    lea after_read(%rip), %rcx
    jmp resume
check_write:
    cmp $6, %ecx
    jne done
    lea write_fault(%rip), %rcx
    cmp %rcx, %rax
    jne done
    lea after_write(%rip), %rcx
resume:
    mov %rcx, 168(%rdx)
    incb stage(%rip)
done:
    ret

.data
action:
    .quad handler, 0x04000004, signal_restorer, 0
stage:
    .byte 0
.section .note.GNU-stack,"",@progbits
