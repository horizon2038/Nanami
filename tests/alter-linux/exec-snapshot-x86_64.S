/* Build as a static x86_64 executable. The first instruction runs in the
 * last complete RX page, with a second cold instruction fetch halfway in. */
.section .text
.p2align 12
head:
    .byte 0x43
.org 4 * 1024 * 1024
data_page:
    .byte 0x5a
.org 9 * 1024 * 1024
middle:
    mov $42, %eax
    ret
.org 18 * 1024 * 1024
.global _start
_start:
    cmpb $0x43, head(%rip)
    jne fail
    call middle
    cmp $42, %eax
    jne fail

    /* Take a private write fault on a different, still untouched page.
     * The parent and the next exec must both retain the original byte. */
    mov $57, %eax
    syscall
    test %rax, %rax
    js fail
    jz child
    mov %rax, %rdi
    sub $16, %rsp
    mov %rsp, %rsi
    xor %edx, %edx
    xor %r10d, %r10d
    mov $61, %eax
    syscall
    cmp %rdi, %rax
    jne fail
    cmpl $0, (%rsp)
    jne fail
    cmpb $0x5a, data_page(%rip)
    jne fail
    mov $1, %eax
    mov $1, %edi
    lea marker(%rip), %rsi
    mov $(marker_end - marker), %edx
    syscall
    cmp %rdx, %rax
    jne fail
    jmp success
child:
    lea data_page(%rip), %rdi
    mov $4096, %esi
    mov $3, %edx
    mov $10, %eax
    syscall
    test %rax, %rax
    jne fail
    movb $0xa5, data_page(%rip)
    cmpb $0xa5, data_page(%rip)
    jne fail
success:
    xor %edi, %edi
    jmp exit
fail:
    mov $1, %edi
exit:
    mov $60, %eax
    syscall
    ud2
marker:
    .ascii "EXEC-SNAPSHOT-PASS\n"
marker_end:
.p2align 12, 0
.section .note.GNU-stack,"",@progbits
