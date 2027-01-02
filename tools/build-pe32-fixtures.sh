#!/usr/bin/env bash
# Rebuilds tests/pe32/*.exe from tests/pe32/*.c with MinGW-w64's 32-bit
# toolchain (i686-w64-mingw32-gcc), the PE32 counterpart of
# tools/build-pe-fixtures.sh. Kept as a separate script, not a case in
# that one, because that script is hard-wired to the 64-bit compiler and
# its per-fixture extra-library table; these two fixtures don't need it.
#
# --no-insert-timestamp keeps rebuilds byte-identical when nothing
# changed, same reasoning as the PE32+ script.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cc="${CC:-i686-w64-mingw32-gcc}"
as="${AS:-i686-w64-mingw32-as}"
ld="${LD:-i686-w64-mingw32-ld}"
windres="${WINDRES:-i686-w64-mingw32-windres}"

# entry_tls32.s is hand-assembled, not compiled: this toolchain's C
# compiler cannot produce a real native TLS directory at all (see that
# file's own comment for the throwaway probes that confirmed it), so
# this assembles and links it directly, the real i686-w64-mingw32-ld
# backend's own `_tls_used`-symbol convention doing the real work.
for src in "$root"/tests/pe32/entry_*.s; do
    name="$(basename "$src" .s)"
    obj="$(mktemp -t "$name-XXXXXX.o")"
    "$as" "$src" -o "$obj"
    "$ld" -e _entry --subsystem console --dynamicbase \
        --file-alignment 0x200 --no-insert-timestamp \
        "$obj" -o "$root/tests/pe32/$name.exe"
    rm -f "$obj"
    echo "built tests/pe32/$name.exe ($(wc -c < "$root/tests/pe32/$name.exe") bytes)"
done

for src in "$root"/tests/pe32/entry_*.c; do
    name="$(basename "$src" .c)"
    extra=()
    case "$name" in
        entry_imports32|entry_exitthread32|entry_terminateprocess32|entry_getcurrentprocessid32|entry_lasterror32|entry_getcurrentthreadid32|entry_writefile32|entry_gettickcount32|entry_heap32|entry_fileio32|entry_criticalsection32|entry_resources32|entry_resources_w32|entry_getprocaddress32|entry_rtlunwind32|entry_textconv32|entry_sysinfo32|entry_virtualprotect32|entry_heapcreate32|entry_tlsapi32|entry_threadprio32|entry_getsysteminfo32|entry_fileio_w32|entry_filesys_w32|entry_localeidentity32|entry_pathinfo_w32|entry_startupexc32|entry_comparestring32|entry_comparestringw32|entry_modulefilename32|entry_volumeinfo32|entry_localeinfo32|entry_dateformat32|entry_formatmessage32|entry_verconditionmask32|entry_verifyversioninfo32|entry_enumcalendarinfo32|entry_raiseexception32|entry_diskpath32|entry_findfile32|entry_syncevents32|entry_virtualquery32|entry_getcommandline32|entry_loadlibrary_native32) extra=(-lkernel32) ;;
        entry_oleaut32|entry_safearray32|entry_varianttype32) extra=(-loleaut32) ;;
        entry_registry32) extra=(-ladvapi32) ;;
        entry_tokenadmin32|entry_stringsd32) extra=(-ladvapi32 -lkernel32) ;;
        entry_comctl32) extra=(-lcomctl32) ;;
        entry_charutil32|entry_windows32) extra=(-luser32 -lkernel32) ;;
    esac
    # A fixture with its own entry_NAME.rc gets a real `.rsrc` section,
    # compiled by windres into a plain COFF object and linked in
    # alongside the C source - entry_resources32 is the first (and so
    # far only) fixture that needs one.
    rsrc_obj=()
    rc="$root/tests/pe32/$name.rc"
    if [[ -f "$rc" ]]; then
        obj="$(mktemp -t "$name-rc-XXXXXX.o")"
        "$windres" "$rc" -O coff -o "$obj"
        rsrc_obj=("$obj")
    fi
    "$cc" -O1 -s -nostdlib -ffreestanding -fno-asynchronous-unwind-tables -fno-ident \
        -fno-stack-protector -Wall -Wextra \
        -Wl,-e,_entry -Wl,--subsystem,console -Wl,--dynamicbase \
        -Wl,--stack,0x40000 -Wl,--file-alignment,0x200 -Wl,--no-insert-timestamp \
        "$src" "${extra[@]}" "${rsrc_obj[@]}" -o "$root/tests/pe32/$name.exe"
    if [[ ${#rsrc_obj[@]} -gt 0 ]]; then
        rm -f "${rsrc_obj[@]}"
    fi
    # Independent record of the import table, from binutils rather than
    # from Tequila. objdump -p's 32-bit function-listing line is laid out
    # with runs of spaces, not the tabs the PE32+ script's awk expects
    # (observed on this binutils; that script's regex may simply be stale
    # against a newer one), so this uses its own pattern and converts the
    # hex hint it reports to the decimal form the PE32+ oracle files use.
    "${cc%gcc}objdump" -p "$root/tests/pe32/$name.exe" | awk '
        /^ [0-9a-f]+\t[0-9a-f]+ [0-9a-f]+ [0-9a-f]+ [0-9a-f]+ [0-9a-f]+$/ { thunk = $6 }
        /^\tDLL Name: /                                       { print $3, "iat=0x" thunk }
        /^\t[0-9a-f]+  <none>  [0-9a-f]+  [A-Za-z_]/           { printf "  %s hint=%d\n", $4, strtonum("0x" $3) }
    ' > "$root/tests/pe32/$name.imports"
    echo "built tests/pe32/$name.exe ($(wc -c < "$root/tests/pe32/$name.exe") bytes)"
done
