    # As entry_tls32.s (see its own comment for why this is
    # hand-assembled rather than compiled), plus a real,
    # non-null AddressOfCallBacks: a one-entry, null-terminated array
    # pointing at tls_callback, proving tequila-loader32 actually
    # invokes it - with the real stdcall arguments real Windows itself
    # passes (DllHandle, Reason, Reserved) - before entry() ever runs,
    # not just that it parses the field.
    .intel_syntax noprefix

    .section .tls,"w"
    .globl tls_template_start
tls_template_start:
    .long 0xDEADBEEF
tls_template_end:

    .data
    .globl __tls_index
__tls_index:
    .long 0xFFFFFFFF

    .section .rdata,"dr"
    .globl __tls_used
__tls_used:
    .long tls_template_start   # StartAddressOfRawData
    .long tls_template_end     # EndAddressOfRawData
    .long __tls_index          # AddressOfIndex
    .long tls_callback_array   # AddressOfCallBacks
    .long 0                    # SizeOfZeroFill
    .long 0                    # Characteristics

    .align 4
    .globl tls_callback_array
tls_callback_array:
    .long tls_callback
    .long 0

    # entry(): reads back whatever tls_callback below wrote into the
    # module's own TLS block - proving the callback ran, with real
    # TLS/FS access of its own, strictly before this does.
    .text
    .globl _entry
_entry:
    mov eax, fs:[0x2c]
    mov ecx, dword ptr [__tls_index]
    mov eax, dword ptr [eax + ecx*4]
    mov eax, dword ptr [eax]
    ret

    # tls_callback(DllHandle, Reason, Reserved) - real NTAPI/stdcall:
    # [esp+4]=DllHandle, [esp+8]=Reason, [esp+12]=Reserved, cleans up
    # its own 12 bytes of arguments on return (`ret 12`). Writes
    # (Reason << 8 | Reserved) into the TLS block, so entry()'s result
    # pins down the *exact* argument values tequila-loader32 passed,
    # not just that something ran: DLL_PROCESS_ATTACH (1) and 0 give
    # exactly 0x100.
    .globl tls_callback
tls_callback:
    mov eax, fs:[0x2c]
    mov ecx, dword ptr [__tls_index]
    mov eax, dword ptr [eax + ecx*4]
    mov ecx, dword ptr [esp + 8]
    shl ecx, 8
    mov edx, dword ptr [esp + 12]
    or ecx, edx
    mov dword ptr [eax], ecx
    ret 12
