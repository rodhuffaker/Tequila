#!/usr/bin/env bash
# Rebuilds tests/pe/*.exe from tests/pe/*.c with MinGW-w64.
#
# The build is reproducible: --no-insert-timestamp keeps the linker from
# writing the build time (and the checksum that depends on it) into every
# image, so rebuilding changes no file unless its source changed. Check with
#   tools/build-pe-fixtures.sh && sha256sum tests/pe/*.exe tests/pe/dll/*.{exe,dll} > a
#   tools/build-pe-fixtures.sh && sha256sum tests/pe/*.exe tests/pe/dll/*.{exe,dll} | cmp - a
#
# Each fixture is a freestanding console executable with entry point
# `entry`. --dynamicbase makes the linker emit base relocations, so the
# loader's relocation path is exercised when the image lands away from its
# preferred base; --stack sets a stack size distinct from the default so
# tests can tell it was honored.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cc="${CC:-x86_64-w64-mingw32-gcc}"

for src in "$root"/tests/pe/entry_*.c; do
    name="$(basename "$src" .c)"
    extra=()
    cflags=()
    case "$name" in
        entry_parameters | entry_teb | entry_tls | entry_procaddr | entry_imports | entry_import_calls | entry_exit | entry_memory | entry_handles | entry_files | entry_threads | entry_thread_exit | entry_thread_sleeper | entry_thread_spinner | entry_cat | entry_environment | entry_critsec | entry_multibyte_utf8) extra=(-lkernel32) ;;
        entry_resources | entry_menus | entry_accelerators | entry_accelerator_exit | entry_dialog | entry_controls | entry_gui_form | entry_lists | entry_combos | entry_dialog_keys)
            mkdir -p "$root/target"
            "${cc%gcc}windres" "${src%.c}.rc" -o "$root/target/$name.o"
            extra=("$root/target/$name.o" -lkernel32 -luser32 -lgdi32) ;;
        entry_toolbar | entry_rebar | entry_statusbar) extra=(-lkernel32 -luser32 -lgdi32 -lcomctl32) ;;
        entry_storage) extra=(-lole32 -lkernel32) ;;
        entry_richedit_stream | entry_richedit_roundtrip | entry_richedit_format | entry_richedit_font | entry_richedit_paragraph) extra=(-lkernel32 -luser32) ;;
        entry_timeout | entry_timeout_spin) extra=(-lkernel32) ;;
        entry_printing) extra=(-lkernel32 -lcomdlg32) ;;
        entry_file_dialog_cancel | entry_file_dialog_selected | entry_file_dialog_extensions | entry_file_dialog_overwrite | entry_file_dialog_explicit | entry_file_dialog_filters | entry_file_dialog_custom) extra=(-lkernel32 -lcomdlg32) ;;
        entry_unimplemented) extra=(-luser32) ;;
        entry_imports_multi) extra=(-lkernel32 -luser32 -ladvapi32) ;;
        entry_registry) extra=(-lkernel32 -ladvapi32) ;;
        entry_window | entry_window_threads | entry_timers | entry_window_query | entry_menu_ui | entry_menu_navigation | entry_menu_track) extra=(-lkernel32 -luser32) ;;
        entry_window_place | entry_window_placement | entry_gui_hello | entry_input) extra=(-lkernel32 -luser32 -lgdi32) ;;
        entry_format) extra=(-lkernel32 -luser32 -lmsvcrt) ;;
        entry_msgbox | entry_winbars) extra=(-lkernel32 -luser32) ;;
        entry_paint | entry_draw | entry_regions | entry_text | entry_figures | entry_brushes) extra=(-lkernel32 -luser32 -lgdi32) ;;
        # Unwinding needs the .pdata/.xdata the other fixtures leave out.
        entry_setjmp | entry_crt_exit | entry_crt_data | entry_crt_iob | entry_crt_stream) extra=(-lmsvcrt -lkernel32) ;;
        entry_unwind | entry_seh*) extra=(-lkernel32); cflags=(-fasynchronous-unwind-tables) ;;
    esac
    "$cc" -O1 -s -nostdlib -ffreestanding -fno-asynchronous-unwind-tables -fno-ident \
        -fno-stack-protector -mno-stack-arg-probe -Wall -Wextra "${cflags[@]}" \
        -Wl,-e,entry -Wl,--subsystem,console -Wl,--dynamicbase \
        -Wl,--stack,0x40000 -Wl,--file-alignment,0x200 -Wl,--no-insert-timestamp \
        "$src" "${extra[@]}" -o "$root/tests/pe/$name.exe"
    # Independent record of the import table, from binutils rather than
    # from Tequila: "<dll> iat=<FirstThunk RVA>" then "  <function> hint=<n>".
    x86_64-w64-mingw32-objdump -p "$root/tests/pe/$name.exe" | awk '
        /^ [0-9a-f]+\t[0-9a-f]+ [0-9a-f]+ [0-9a-f]+ [0-9a-f]+ [0-9a-f]+$/ { thunk = $6 }
        /^\tDLL Name: /                                                   { print $3, "iat=0x" thunk }
        /^\t[0-9a-f]+\t +[0-9]+ +[A-Za-z_]/                               { print "  " $3, "hint=" $2 }
    ' > "$root/tests/pe/$name.imports"
    echo "built tests/pe/$name.exe ($(wc -c < "$root/tests/pe/$name.exe") bytes)"
done

# ---- A normally linked C++ program (tests/pe/cxx_throw.cpp) ---------------
# Not freestanding: the real MinGW C++ runtime, statically linked, so a
# throw runs GCC's own personality routine through Tequila's SEH dispatch.
"${cc%gcc}g++" -O0 -s -static -static-libgcc -static-libstdc++ -Wl,--no-insert-timestamp \
    "$root/tests/pe/cxx_throw.cpp" -o "$root/tests/pe/cxx_throw.exe"
echo "built tests/pe/cxx_throw.exe ($(wc -c < "$root/tests/pe/cxx_throw.exe") bytes)"

# ---- Application DLL fixtures (tests/pe/dll) ------------------------------
# A small dependency graph: app_chain -> libmid -> libbase; app_fwd -> libfwd
# (forwarders) -> libbase; app_ordinal -> libbase by ordinal; app_bad ->
# libbad (DllMain fails) -> libbase.
dll="$root/tests/pe/dll"
dllflags=(-O1 -s -nostdlib -ffreestanding -fno-asynchronous-unwind-tables -fno-ident
          -fno-stack-protector -Wall -Wextra -Wl,--dynamicbase -Wl,--no-insert-timestamp)
dlltool="${cc%gcc}dlltool"

build_dll() {  # build_dll name [extra args...]
    local name="$1"; shift
    "$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/$name.c" "$@" -o "$dll/$name.dll"
    echo "built tests/pe/dll/$name.dll ($(wc -c < "$dll/$name.dll") bytes)"
}
build_dll libbase "$dll/libbase.def" -lkernel32
build_dll libmid "$dll/libbase.dll" -lkernel32
build_dll libfwd "$dll/libfwd.def"
build_dll liblookup "$dll/liblookup.def"
build_dll libbad "$dll/libbase.dll" -lkernel32
build_dll libpure
build_dll libplug
build_dll libvisible "$dll/libplug.dll" -lkernel32 '-DSELF_NAME="libvisible.dll"'
"$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/libvisible.c" "$dll/libplug.dll" -lkernel32 '-DSELF_NAME="librefuse.dll"' -DFAIL_ATTACH -o "$dll/librefuse.dll"

build_app() {  # build_app name [extra args...]
    local name="$1"; shift
    "$cc" "${dllflags[@]}" -Wl,-e,entry -Wl,--subsystem,console "$dll/$name.c" "$@" -o "$dll/$name.exe"
    x86_64-w64-mingw32-objdump -p "$dll/$name.exe" | awk '
        /^ [0-9a-f]+\t[0-9a-f]+ [0-9a-f]+ [0-9a-f]+ [0-9a-f]+ [0-9a-f]+$/ { thunk = $6 }
        /^\tDLL Name: /                                                   { print $3, "iat=0x" thunk }
        /^\t[0-9a-f]+\t +[0-9]+ +[A-Za-z_]/                               { print "  " $3, "hint=" $2 }
        /^\t +[0-9a-f]+\t +[0-9]+ *$/                                     { print "  #" $2 }
    ' > "$dll/$name.imports"
    echo "built tests/pe/dll/$name.exe ($(wc -c < "$dll/$name.exe") bytes)"
}
# A dependency cycle needs each side's import library before either DLL
# exists, so they come from the .def files.
"$dlltool" -d "$dll/libcyca.def" -l "$dll/libcyca.a"
"$dlltool" -d "$dll/libcycb.def" -l "$dll/libcycb.a"
build_dll libcyca "$dll/libcycb.a" -lkernel32
build_dll libcycb "$dll/libcyca.a" -lkernel32
rm -f "$dll/libcyca.a" "$dll/libcycb.a"

build_app app_chain "$dll/libmid.dll" "$dll/libbase.dll" -lkernel32
build_app app_mid "$dll/libmid.dll"
build_app app_fwd "$dll/libfwd.dll"
build_app app_bad "$dll/libbad.dll"
build_app app_pure "$dll/libpure.dll" -lkernel32
build_app app_cycle "$dll/libcyca.dll"
# app_dynamic's import table names no DLL of its own: libplug.dll is loaded
# only by its own LoadLibraryA call, at run time.
build_app app_dynamic -lkernel32
# Ordinal-only import library for libbase's base_add (@2).
"$dlltool" -d "$dll/ordinal.def" -l "$dll/libbase_ordinal.a"
build_app app_ordinal "$dll/libbase_ordinal.a"
rm -f "$dll/libbase_ordinal.a"

build_app app_module_names "$dll/libbase.dll" -lkernel32
build_app app_ldr "$dll/libbase.dll" -lkernel32

build_app app_visible -lkernel32

build_app app_lookup -lkernel32

build_dll libdyntls -lkernel32 '-DSELF_NAME="libdyntls.dll"'
"$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/libdyntls.c" -lkernel32 '-DSELF_NAME="libtlsrefuse.dll"' -DFAIL_ATTACH -o "$dll/libtlsrefuse.dll"
build_app app_dyntls -lkernel32

"$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/libdyntls.c" -lkernel32 '-DSELF_NAME="libtlsinvalid.dll"' -DINVALID_CALLBACK -o "$dll/libtlsinvalid.dll"

"$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/liblife.c" -lkernel32 -DLEAF -DLIFE_ID=3 '-DSELF_NAME="liblife_dep.dll"' -o "$dll/liblife_dep.dll"
"$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/liblife.c" "$dll/liblife_dep.dll" -lkernel32 -DLIFE_ID=1 '-DSELF_NAME="liblife_a.dll"' -o "$dll/liblife_a.dll"
"$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/liblife.c" "$dll/liblife_dep.dll" -lkernel32 -DLIFE_ID=2 '-DSELF_NAME="liblife_b.dll"' -o "$dll/liblife_b.dll"
build_app app_lifetime "$dll/libpure.dll" -lkernel32

"$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/libnotify.c" -lkernel32 -DLEAF -DNOTIFY_ID=1 '-DSELF_NAME="libnotify_dep.dll"' -o "$dll/libnotify_dep.dll"
for kind in static dyn temp; do
    case "$kind" in static) notify_id=2;; dyn) notify_id=3;; temp) notify_id=4;; esac
    "$cc" "${dllflags[@]}" -shared -Wl,-e,DllMain "$dll/libnotify.c" "$dll/libnotify_dep.dll" -lkernel32 "-DNOTIFY_ID=$notify_id" "-DSELF_NAME=\"libnotify_$kind.dll\"" -o "$dll/libnotify_$kind.dll"
done
build_app app_notify "$dll/libnotify_static.dll" -lkernel32
