.section .text.nanami_continuation,"ax",%progbits
.balign 16
.global nanami_continuation_start
nanami_continuation_start:
    adr x19, nanami_continuation_config
    movz x0, {os_port_hi}, lsl #48
    mov x4, {create}
    mov x5, 23
    mov x6, 1
    mov x2, 7
    bl .Lcontinuation_rpc
    movz x0, {os_port_hi}, lsl #48
    mov x4, {connect}
    mov x5, 22
    ldp x6, x7, [x19]
    ldr x9, [x19, #16]
    mov x2, 11
    bl .Lcontinuation_rpc
    movz x0, {service_port_hi}, lsl #48
    ldr x4, [x19, #24]
    mov x5, 23
    mov x2, 5
    bl .Lcontinuation_rpc
.Lcontinuation_wait:
    mov x8, {kernel_call}
    movz x0, {wake_port_hi}, lsl #48
    mov x1, {wait}
    svc #0
    cbz x0, .Lcontinuation_exit
.Lcontinuation_work:
    movz x0, {service_port_hi}, lsl #48
    ldr x4, [x19, #32]
    mov x2, 3
    bl .Lcontinuation_rpc
    cbnz x6, .Lcontinuation_exit
    cbnz x5, .Lcontinuation_work
    b .Lcontinuation_wait
.Lcontinuation_rpc:
    mov x8, {kernel_call}
    mov x1, {call}
    svc #0
    cbz x0, .Lcontinuation_exit
    tst x2, #0x6000
    b.ne .Lcontinuation_exit
    and x2, x2, #0x1fe
    cmp x2, #6
    b.lo .Lcontinuation_exit
    cbnz x4, .Lcontinuation_exit
    ret
.Lcontinuation_exit:
    mov x8, {kernel_call}
    movz x0, {os_port_hi}, lsl #48
    mov x1, {call}
    mov x2, 7
    mov x4, {exit}
    mov x5, 0
    mov x6, 0
    svc #0
    brk #0
.balign 8
.global nanami_continuation_config
nanami_continuation_config:
    .zero 40
.global nanami_continuation_end
nanami_continuation_end:
