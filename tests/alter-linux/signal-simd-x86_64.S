// Link with signals-x86_64.S. A peer interrupts a running thread, then
// interrupts the same signal's handler once it unblocks in rt_sigsuspend.
.text
.global test_main
test_main:
    mov $10, %edi
    lea action(%rip), %rsi
    xor %edx, %edx
    mov $8, %r10d
    mov $13, %eax
    syscall
    test %rax, %rax
    jne failed
    mov $39, %eax
    syscall
    mov %eax, leader(%rip)
    mov $0x10f00, %edi
    lea stack_top(%rip), %rsi
    mov $56, %eax
    syscall
    test %rax, %rax
    js failed
    jz peer
    fld1
    ldmxcsr rounding(%rip)
    vmovdqu pattern(%rip), %ymm15
    movl $1, phase(%rip)
    mov $1000000000, %ecx
1:
    cmpl $3, phase(%rip)
    je resumed
    dec %ecx
    jnz 1b
    jmp failed
resumed:
    vmovdqu %ymm15, result(%rip)
    lea result(%rip), %rdi
    lea pattern(%rip), %rsi
    mov $4, %ecx
    repe cmpsq
    jne lost_ymm
    stmxcsr result(%rip)
    cmpl $0x3f80, result(%rip)
    jne failed
    fistpl result(%rip)
    cmpl $1, result(%rip)
    jne failed
    cmpl $2, seen(%rip)
    jne failed
    xor %eax, %eax
    ret
lost_ymm:
    mov $72, %eax
    ret
failed:
    mov $71, %eax
    ret

peer:
    mov leader(%rip), %edi
    mov %edi, %esi
    mov $10, %edx
    mov $1, %r8d
2:
    cmp %r8d, phase(%rip)
    jne 2b
    mov $234, %eax
    syscall
    test %rax, %rax
    jne peer_failed
    inc %r8d
    cmp $3, %r8d
    jne 2b
    xor %edi, %edi
    mov $60, %eax
    syscall
peer_failed:
    mov $73, %edi
    mov $231, %eax
    syscall
    ud2

handler:
    fninit
    vzeroall
    ldmxcsr normal(%rip)
    call check_context
    cmpl $2, phase(%rip)
    je done
    vmovdqu pattern(%rip), %ymm1
    movl $2, phase(%rip)
    lea mask(%rip), %rdi
    mov $8, %esi
    mov $130, %eax
    syscall
    cmp $-4, %rax
    jne bad_return
    vextractf128 $1, %ymm1, %xmm2
    vmovq %xmm2, %rax
    cmp pattern+16(%rip), %rax
    je wake
bad_return:
    movl $-1, seen(%rip)
wake:
    movl $3, phase(%rip)
    ret
check_context:
    mov leader(%rip), %eax
    cmp %eax, 16(%rsi)
    jne done
    // ucontext.uc_mcontext.fpregs points to an aligned x86 extended frame.
    mov 224(%rdx), %rax
    test %rax, %rax
    je done
    test $63, %al
    jne done
    cmpl $0x46505853, 464(%rax)
    jne done
    mov 468(%rax), %ecx
    cmpl $0x46505845, -4(%rax,%rcx)
    jne done
    incl seen(%rip)
done:
    ret

.section .rodata
.balign 8
action: .quad handler, 0x04000004, signal_restorer, 0
mask: .quad -513
pattern: .quad 0x1122334455667788, 0x8765432187654321, 0x0123456789abcdef, 0x13579bdf02468ace
rounding: .long 0x3f80
normal: .long 0x1f80
.bss
result: .skip 32
seen: .skip 4
phase: .skip 4
leader: .skip 4
.balign 16
.skip 16384
stack_top:
.section .note.GNU-stack,"",@progbits
