// Default restorer at offset 0, handler entry at offset 8.
mov eax, 15
syscall
int3

// Save before touching any FP register. Keep the ucontext argument in RCX
// while EDX:EAX holds the XSAVE mask.
mov rcx, rdx
mov eax, {mask}
xor edx, edx
xsave64 [rsp + {fp}]
mov rdx, rcx
fninit
vzeroall
sub rsp, 8
mov dword ptr [rsp], 0x1f80
ldmxcsr [rsp]
xor eax, eax
call r8
add rsp, 8

// Return to the original SA_RESTORER (or the default above) with the
// same stack pointer it would see after a direct handler return.
mov eax, {mask}
xor edx, edx
xrstor64 [rsp + {fp}]
ret
