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
begin_case roundtrip_control
    switch_side 0, SAVE, PEER
    switch_side 0, PEER, SAVE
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
    dq empty, cpuid_0, read_cr3, read_cr4, reload_cr3, read_gs, write_fs
    dq swap_gs_pair, rdmsr_kernel_gs, wrmsr_kernel_gs, xgetbv_0, fpu, same_root, sample_tsc
    dq roundtrip_control, roundtrip_fpu, roundtrip_dirty_control, roundtrip_dirty_fpu
cases_end:
align 32
guest_vector:
    dq 0x0123456789abcdef, 0xfedcba9876543210, 0x13579bdf2468ace0, 0xdeadbeefcafebabe
file_end:
