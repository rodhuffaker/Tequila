    # entry() installs two real EXCEPTION_REGISTRATION_RECORDs on
    # fs:[0] (push handler; push fs:[0]; mov fs:[0], esp - the exact
    # real mechanism, not a synthetic stand-in) before deliberately
    # faulting, proving tequila-loader32's dispatch_seh actually walks
    # the chain and calls each real handler, with real EXCEPTION_
    # RECORD/CONTEXT data and the cdecl convention real Windows itself
    # uses - not just that the final outcome happens to look right.
    #
    #   handler1 (the chain's head, installed last - walked first)
    #   unconditionally returns ExceptionContinueSearch (1): "not
    #   mine" - proves the walk continues past a decline rather than
    #   stopping there.
    #
    #   handler2 (installed first, walked second and last) actually
    #   inspects its own real ExceptionRecord*: only if
    #   ExceptionCode == STATUS_ACCESS_VIOLATION (0xC0000005) *and*
    #   ExceptionInformation[1] (the faulting address) == 0 does it
    #   return ExceptionContinueExecution (0) - real, correct data
    #   from tequila-loader32 is a hard requirement for reaching that
    #   outcome, not a coincidence of some default. If the data were
    #   wrong (garbage, zeroed, or simply not built), handler2 instead
    #   returns ExceptionContinueSearch (1) too, which - since it is
    #   also the chain's last frame - ends the walk as an ordinary
    #   unhandled exception instead, a visibly different result a
    #   test can tell apart from the correct one.
    .intel_syntax noprefix

    .text
    .globl _entry
_entry:
    # Install handler2's frame first: it becomes `Next` once
    # handler1's frame is installed on top of it below.
    lea eax, [handler2]
    push eax
    push fs:[0]
    mov fs:[0], esp

    # Install handler1's frame: it becomes the new chain head
    # (fs:[0]), walked before handler2's.
    lea eax, [handler1]
    push eax
    push fs:[0]
    mov fs:[0], esp

    # Deliberate fault: the same null-pointer write entry_fault32.s
    # and entry_tlsfault32.s already use.
    mov dword ptr [0], 0xDEADBEEF
    ret

    # handler1(ExceptionRecord*, EstablisherFrame, ContextRecord*,
    # DispatcherContext) - cdecl, so this cleans up nothing of its
    # own: plain `ret` pops tequila-loader32's own synthetic return
    # address, same as any other fresh call32 excursion.
handler1:
    mov eax, 1
    ret

    # handler2 - real EXCEPTION_RECORD field offsets: ExceptionCode
    # at +0, ExceptionInformation[1] (the faulting address, for an
    # access violation) at +24.
handler2:
    mov ecx, dword ptr [esp + 4]
    cmp dword ptr [ecx], 0xC0000005
    jne handler2_decline
    cmp dword ptr [ecx + 24], 0
    jne handler2_decline
    xor eax, eax
    ret
handler2_decline:
    mov eax, 1
    ret
