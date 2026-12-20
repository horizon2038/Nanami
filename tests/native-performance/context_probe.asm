; Freestanding diagnostic for a QEMU multiboot PC. The BSP runs one batch
; per request. No UART, firmware calls or host notifications in a batch.
bits 32
org 0x100000
%define MAGIC 0x1badb002
%define FLAGS 0x10000
%define PML4 0x110000
%define SAVE 0x114000
%define PEER 0x115000
%define INITIAL 0x116000
%define CHECK 0x117000
%define MAIL 0x118000

dd MAGIC, FLAGS, -(MAGIC + FLAGS)
dd $$, $$, file_end, file_end, boot

boot:
    cli
    cld
    mov edi, PML4
    xor eax, eax
    mov ecx, (MAIL - PML4) / 4
    rep stosd
    mov dword [PML4], PML4 + 0x1003
    mov dword [PML4 + 0x1000], PML4 + 0x2003
    mov dword [PML4 + 0x2000], 0x83
    lgdt [gdtr]
    mov eax, 0x506a0
    mov cr4, eax
    mov eax, PML4
    mov cr3, eax
    mov ecx, 0xc0000080
    rdmsr
    or eax, 1 << 8
    wrmsr
    mov eax, cr0
    and eax, ~12
    or eax, 0x80000003
    mov cr0, eax
    jmp 8:long_mode

align 8
gdt:
    dq 0, 0x00af9a000000ffff, 0x00cf92000000ffff
gdtr:
    dw $ - gdt - 1
    dd gdt

bits 64
default abs
long_mode:
    mov ax, 16
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov esp, 0x1ff000
    xor ecx, ecx
    mov eax, 7
    xor edx, edx
    xsetbv
    fninit
    vzeroall
    xsave64 [INITIAL]
    xsave64 [PEER]
    xsave64 [SAVE]
    mov eax, 1
    cpuid
    shr ebx, 24
    mov [MAIL + 24], ebx
    xor r15d, r15d
    mov dword [MAIL + 28], (cases_end - cases) / 8
    mov dword [MAIL + 32], 0x1234abcd
wait_for_request:
    cmp [MAIL + 4], r15d
    je wait_for_request
    mov r15d, [MAIL + 4]
    mov eax, [MAIL + 8]
    cmp eax, (cases_end - cases) / 8
    jae halt
    mov r12, [cases + rax * 8]
    mov r13d, [MAIL + 12]
    test r13d, r13d
    jz halt
    ; Set up outside the interval. The two images have different YMM0
    ; values. Restoring SAVE associates XSAVEOPT with the correct area.
    cmp r12, roundtrip_control
    jb .timed
    mov eax, 7
    xor edx, edx
    xrstor64 [INITIAL]
    xsave64 [PEER]
    vmovaps ymm0, [guest_vector]
    xsave64 [SAVE]
    xrstor64 [SAVE]
.timed:
    lfence
    rdtsc
    shl rdx, 32
    or rax, rdx
    mov r14, rax
    lfence
    jmp r12

%macro finish 0
    dec r13d
    jnz %$body
    jmp finished
    %pop
%endmacro
%macro begin_case 1
    %push
    align 32
    %1:
    %$body:
%endmacro
%macro fpu_pair 0
    mov eax, 7
    xor edx, edx
    xsaveopt64 [SAVE]
    xrstor64 [SAVE]
%endmacro
%macro set_gs 0
    mov ecx, 0xc0000102
    xor eax, eax
    xor edx, edx
    wrmsr
%endmacro
%macro switch_side 3
    %if %1
        mov eax, 7
        xor edx, edx
        xsaveopt64 [%2]
        xrstor64 [%3]
    %endif
    xor eax, eax
    wrfsbase rax
    set_gs
    mov rax, cr3
    cmp rax, PML4
    jne halt
%endmacro

; CR0.TS starts clear. Each timed case restores it before returning.
; Separate read, read/write of the same value, and CLTS on a clear bit.
begin_case read_cr0
    mov rax, cr0
    finish
begin_case write_same_cr0
    mov rax, cr0
    mov cr0, rax
    finish
begin_case clts_clear
    clts
    finish
begin_case ts_mov
    mov rbx, cr0
    mov rax, rbx
    or rax, 8
    mov cr0, rax
    mov cr0, rbx
    finish
begin_case ts_clts
    mov rax, cr0
    or rax, 8
    mov cr0, rax
    clts
    finish
begin_case empty
    finish
begin_case cpuid_0
    xor eax, eax
    cpuid
    finish
begin_case read_cr3
    mov rax, cr3
    finish
begin_case read_cr4
    mov rax, cr4
    finish
begin_case reload_cr3
    mov eax, PML4
    mov cr3, rax
    finish
begin_case read_gs
    rdgsbase rax
    finish
begin_case write_fs
    xor eax, eax
    wrfsbase rax
    finish
begin_case swap_gs_pair
    swapgs
    swapgs
    finish
begin_case rdmsr_kernel_gs
    mov ecx, 0xc0000102
    rdmsr
    finish
begin_case wrmsr_kernel_gs
    set_gs
    finish
begin_case xgetbv_0
    xor ecx, ecx
    xgetbv
    finish
begin_case fpu
    fpu_pair
    finish
begin_case same_root
    fpu_pair
    xor eax, eax
    wrfsbase rax
    set_gs
    mov rax, cr3
    cmp rax, PML4
    jne halt
    finish
begin_case sample_tsc
    rdtsc
    finish
; One iteration is a full guest -> peer -> guest round trip. The
; controls keep both TLS switches and both CR3 checks.
; This guest has interrupts disabled. No FP/SIMD instruction executes
; while TS is set. Neither the peer nor the controls take a #NM.
%macro enter_integer_peer 0
    mov rax, cr0
    or rax, 8
    mov cr0, rax
    switch_side 0, SAVE, PEER
    clts
%endmacro
%macro guest_only 0
    mov eax, 7
    xor edx, edx
    xsaveopt64 [SAVE]
    enter_integer_peer
    mov eax, 7
    xor edx, edx
    xrstor64 [SAVE]
    switch_side 0, PEER, SAVE
%endmacro
%macro roundtrip_restore_cr0 0
    mov rbx, cr0
    mov rax, rbx
    or rax, 8
    mov cr0, rax
    switch_side 0, SAVE, PEER
    mov cr0, rbx
    switch_side 0, PEER, SAVE
%endmacro
; The peer starts with its own initial image. Model an explicit end of
; its work where no live peer state is needed after the next receive.
%macro roundtrip_discard_peer 0
    switch_side 1, SAVE, PEER
    mov eax, 7
    xor edx, edx
    xrstor64 [SAVE]
    switch_side 0, PEER, SAVE
%endmacro
begin_case roundtrip_control
    switch_side 0, SAVE, PEER
    switch_side 0, PEER, SAVE
    finish
begin_case roundtrip_ts
    enter_integer_peer
    switch_side 0, PEER, SAVE
    finish
begin_case roundtrip_guest
    guest_only
    finish
begin_case roundtrip_ts_mov
    roundtrip_restore_cr0
    finish
begin_case roundtrip_discard
    roundtrip_discard_peer
    finish
begin_case roundtrip_fpu
    switch_side 1, SAVE, PEER
    switch_side 1, PEER, SAVE
    finish
begin_case roundtrip_dirty_control
    vmovaps ymm0, [guest_vector]
    switch_side 0, SAVE, PEER
    switch_side 0, PEER, SAVE
    finish
begin_case roundtrip_dirty_ts
    vmovaps ymm0, [guest_vector]
    enter_integer_peer
    switch_side 0, PEER, SAVE
    finish
begin_case roundtrip_dirty_guest
    vmovaps ymm0, [guest_vector]
    guest_only
    finish
begin_case roundtrip_dirty_ts_mov
    vmovaps ymm0, [guest_vector]
    roundtrip_restore_cr0
    finish
begin_case roundtrip_dirty_discard
    vmovaps ymm0, [guest_vector]
    roundtrip_discard_peer
    finish
begin_case roundtrip_dirty_fpu
    vmovaps ymm0, [guest_vector]
    switch_side 1, SAVE, PEER
    switch_side 1, PEER, SAVE
    finish

finished:
    lfence
    rdtsc
    shl rdx, 32
    or rax, rdx
    sub rax, r14
    mov [MAIL + 16], rax
    cmp r12, roundtrip_control
    jb .ack
    ; Validate both halves of YMM0 after stopping the counter.
    vmovaps [CHECK], ymm0
    mov esi, CHECK
    mov edi, guest_vector
    mov ecx, 4
    repe cmpsq
    jne halt
    mov eax, 7
    xor edx, edx
    xrstor64 [PEER]
    vmovaps [CHECK], ymm0
    mov edi, CHECK
    mov ecx, 4
    xor eax, eax
    repe scasq
    jne halt
    mov eax, 7
    xrstor64 [INITIAL]
    xsave64 [SAVE]
.ack:
    mov [MAIL], r15d
    jmp wait_for_request
halt:
    hlt
    jmp halt

align 8
cases:
    dq read_cr0, write_same_cr0, clts_clear, ts_mov, ts_clts
    dq empty, cpuid_0, read_cr3, read_cr4, reload_cr3, read_gs, write_fs
    dq swap_gs_pair, rdmsr_kernel_gs, wrmsr_kernel_gs, xgetbv_0, fpu, same_root, sample_tsc
    dq roundtrip_control, roundtrip_ts, roundtrip_guest, roundtrip_ts_mov, roundtrip_discard, roundtrip_fpu
    dq roundtrip_dirty_control, roundtrip_dirty_ts, roundtrip_dirty_guest, roundtrip_dirty_ts_mov, roundtrip_dirty_discard, roundtrip_dirty_fpu
cases_end:
align 32
guest_vector:
    dq 0x0123456789abcdef, 0xfedcba9876543210, 0x13579bdf2468ace0, 0xdeadbeefcafebabe
file_end:
