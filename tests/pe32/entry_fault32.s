    # A deliberate null-pointer write: proves tequila-loader32's own
    # fault-catching (tequila_abi32::call32_catching_faults) survives a
    # real guest hardware fault instead of taking the whole host
    # process down with it. No TLS directory here on purpose - fault
    # catching is only wired up for the no-TLS path so far (see
    # tequila-loader32's own LoadError::GuestFault doc).
    .intel_syntax noprefix

    .text
    .globl _entry
_entry:
    mov dword ptr [0], 0xDEADBEEF
    ret
