#!/usr/bin/env bash
# Builds tqdraw.exe with MinGW-w64: a Windows GUI program, without the C
# runtime (see tqdraw.c), reproducibly (see tools/build-pe-fixtures.sh).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cc="${CC:-x86_64-w64-mingw32-gcc}"
"${cc%gcc}windres" "$here/tqdraw.rc" -o "$here/tqdraw.res.o"
"$cc" -O2 -s -mwindows -nostdlib -nostartfiles -ffreestanding -fno-asynchronous-unwind-tables \
    -fno-ident -fno-stack-protector -mno-stack-arg-probe -Wall -Wextra \
    -Wl,-e,Start -Wl,--subsystem,windows -Wl,--dynamicbase -Wl,--no-insert-timestamp \
    -Wl,--file-alignment,0x200 \
    "$here/tqdraw.c" "$here/tqdraw.res.o" -lkernel32 -luser32 -lgdi32 -o "$here/tqdraw.exe"
rm -f "$here/tqdraw.res.o"
sha256sum "$here/tqdraw.exe"
