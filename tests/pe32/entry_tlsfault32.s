    # As entry_tls32.s (a real TLS directory, so entry() runs through
    # call32_with_fs32, not plain call32) but entry() deliberately
    # faults instead of reading its TLS block - proves
    # tequila-loader32's fault-catching also survives a real guest
    # hardware fault during an FS-based (TLS) excursion, not just the
    # no-TLS case entry_fault32.s already covers.
    .intel_syntax noprefix

    .section .tls,"w"
    .globl tls_template_start
tls_template_start:
    .long 0x1000
tls_template_end:

    .data
    .globl __tls_index
__tls_index:
    .long 0xFFFFFFFF

    .section .rdata,"dr"
    .globl __tls_used
__tls_used:
    .long tls_template_start
    .long tls_template_end
    .long __tls_index
    .long 0
    .long 0
    .long 0

    .text
    .globl _entry
_entry:
    mov dword ptr [0], 0xDEADBEEF
    ret
