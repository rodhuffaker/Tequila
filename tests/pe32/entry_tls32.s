    # A real native PE32 TLS directory, hand-assembled rather than
    # compiler-generated: the real i686-w64-mingw32 toolchain this
    # fixture set otherwise comes from cannot produce one at all under
    # this project's -nostdlib/-ffreestanding fixture build (confirmed
    # directly - __declspec(thread) is silently dropped with a warning,
    # and GNU __thread pulls in __emutls_get_address, emulated-TLS
    # runtime support nothing here links against).
    #
    # This instead uses the real mechanism MSVC/MinGW CRT startup code
    # itself relies on: a symbol named _tls_used (mangled __tls_used at
    # the object-file level, matching every other 32-bit cdecl symbol's
    # leading underscore), pointing at an IMAGE_TLS_DIRECTORY32
    # structure. GNU ld's own PE backend recognizes that exact name and
    # populates the optional header's TLS data directory entry from it -
    # confirmed with a throwaway probe before writing this: the linked
    # file's data directory entry 9 came back with the real RVA/size of
    # this structure, its three address fields (StartAddressOfRawData,
    # EndAddressOfRawData, AddressOfIndex - genuine absolute VAs baked
    # into .rdata) each got a real IMAGE_REL_BASED_HIGHLOW relocation
    # entry in .reloc, same as any other absolute address reference, so
    # tequila-loader32's existing, already-proven relocation code fixes
    # them up correctly with no TLS-specific relocation handling needed.
    .intel_syntax noprefix

    # The per-module TLS template: one guest-visible __declspec(thread)
    # int, with the sort of nonzero initial value a real one would have
    # (not just 0, which a bug zeroing everything could still pass).
    .section .tls,"w"
    .globl tls_template_start
tls_template_start:
    .long 0x1000
tls_template_end:

    # The module's own TLS slot index - index 0, the only slot there
    # will ever be, since this loader only ever runs one module.
    # tequila-loader32 writes this value itself, at load time, exactly
    # as the real Windows loader would; entry() below reads it back,
    # the same way real compiled __declspec(thread) code does.
    .data
    .globl __tls_index
__tls_index:
    .long 0xFFFFFFFF  # loaded with a value real code could never see,
                        # so a loader that forgets to write it is caught.

    .section .rdata,"dr"
    .globl __tls_used
__tls_used:
    .long tls_template_start   # StartAddressOfRawData
    .long tls_template_end     # EndAddressOfRawData
    .long __tls_index          # AddressOfIndex
    .long 0                    # AddressOfCallBacks: none.
    .long 0                    # SizeOfZeroFill
    .long 0                    # Characteristics

    # entry(): the real compiled access pattern for
    # `return ++tls_counter;` under __declspec(thread)/__thread -
    # fs:[0x2C] (TEB.ThreadLocalStoragePointer) -> the one-entry TLS
    # pointer array real Windows itself uses -> indexed by this
    # module's own _tls_index -> this module's own TLS data block ->
    # the thread-local int itself, read, incremented, and written back
    # (proving write access into the per-image block, not just read).
    .text
    .globl _entry
_entry:
    mov eax, fs:[0x2c]
    mov ecx, dword ptr [__tls_index]
    mov eax, dword ptr [eax + ecx*4]
    mov ecx, dword ptr [eax]
    add ecx, 1
    mov dword ptr [eax], ecx
    mov eax, ecx
    ret
