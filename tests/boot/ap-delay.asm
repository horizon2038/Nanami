; Test-only detour. The host releases the AP through QEMU's GDB stub.
; No delay, gate or trace is linked into the production Kernel.
%if NATIVE_STATE
bits 64
org STUB_ADDRESS
mov rax, GATE_ADDRESS
mov byte [rax + 1], 1
.wait:
cmp byte [rax], 0
jne .released
pause
jmp .wait
.released:
mov rax, AP_ENTRY
jmp rax
%else
bits 32
org STUB_ADDRESS

; Restore the six displaced bytes before accessing flat physical RAM.
mov ax, 0x10
mov ds, ax
mov byte [GATE_ADDRESS + 1], 1
.wait:
cmp byte [GATE_ADDRESS], 0
jne .released
pause
jmp .wait
.released:
jmp RETURN_ADDRESS
%endif
