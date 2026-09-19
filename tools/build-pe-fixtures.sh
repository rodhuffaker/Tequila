#!/usr/bin/env bash
# Rebuilds tests/pe/*.exe from tests/pe/*.c with MinGW-w64.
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
    [ "$name" = entry_imports ] && extra=(-lkernel32)
    "$cc" -O1 -s -nostdlib -ffreestanding -fno-asynchronous-unwind-tables -fno-ident \
        -fno-stack-protector -mno-stack-arg-probe -Wall -Wextra \
        -Wl,-e,entry -Wl,--subsystem,console -Wl,--dynamicbase \
        -Wl,--stack,0x40000 -Wl,--file-alignment,0x200 \
        "$src" "${extra[@]}" -o "$root/tests/pe/$name.exe"
    echo "built tests/pe/$name.exe ($(wc -c < "$root/tests/pe/$name.exe") bytes)"
done
