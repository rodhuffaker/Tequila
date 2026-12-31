    # entry() installs one real EXCEPTION_REGISTRATION_RECORD on
    # fs:[0], then deliberately faults on a null-pointer write - the
    # same fault every other fault fixture here uses - but this
    # fixture's own handler actually *fixes* things: it patches its
    # real CONTEXT*'s Eip past the faulting instruction, to
    # after_fault below, and returns ExceptionContinueExecution (0).
    #
    # Proves tequila-loader32's dispatch_seh can genuinely resume a
    # guest mid-function with a handler-modified register state, not
    # just reach the "a handler asked to resume" point
    # (entry_seh32.exe's own handler2 never patches anything, so
    # resuming it just re-faults at the same instruction) - entry()
    # only reaches `mov eax, 0x12345678; ret` by actually continuing
    # execution at the patched Eip, with its own real CPU state
    # (ecx/edx below) intact from before the fault.
    .intel_syntax noprefix

    .text
    .globl _entry
_entry:
    lea eax, [handler]
    push eax
    push fs:[0]
    mov fs:[0], esp

    # Real register state the resumed guest must still have, proving
    # this is a genuine CPU-state resume, not a fresh call landing on
    # after_fault with everything else reset to zero.
    mov ecx, 0x1111
    mov edx, 0x2222

    # Deliberate fault: the same null-pointer write every other fault
    # fixture here uses.
    mov dword ptr [0], 0xDEADBEEF
after_fault:
    # Unwind this function's own SEH frame before returning - the
    # resumed Esp is still exactly where it was at the moment of the
    # fault (the handler only moved Eip), with this frame's own two
    # pushed dwords still sitting above it; a plain `ret` here, with
    # no cleanup, would pop one of *those* instead of the real return
    # address, found the hard way (ending up executing from whatever
    # garbage half of the old `fs:[0]` chain-head value happened to
    # point at, instead of this test's own two `ret` sites below).
    pop fs:[0]
    add esp, 4

    # If ecx/edx didn't really survive the resume, this would not add
    # up to the sentinel handler and test both check for.
    add ecx, edx
    cmp ecx, 0x3333
    jne wrong_registers
    mov eax, 0x12345678
    ret
wrong_registers:
    mov eax, 0xBAADC0DE
    ret

    # handler(ExceptionRecord*, EstablisherFrame, ContextRecord*,
    # DispatcherContext) - cdecl; ContextRecord is the 3rd argument,
    # at [esp + 12]. CONTEXT.Eip is at offset 184 (0xB8) in the real
    # i386 CONTEXT layout - the same offset tequila-loader32's own
    # dispatch_seh writes Eip to when building this structure.
handler:
    mov eax, dword ptr [esp + 12]
    lea edx, [after_fault]
    mov dword ptr [eax + 184], edx
    xor eax, eax
    ret
