#!/usr/bin/env bash
# Builds the observation probes in lab/probes into lab/probes/bin/*.exe with
# MinGW-w64. The same executables are meant to run on real Windows and on
# Tequila, and their outputs to be compared. Binaries are not committed.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cc="${CC:-x86_64-w64-mingw32-gcc}"
mkdir -p "$root/lab/probes/bin"

for src in "$root"/lab/probes/observe_*.c; do
    name="$(basename "$src" .c)"
    "$cc" -O1 -s -nostdlib -ffreestanding -fno-asynchronous-unwind-tables -fno-ident \
        -fno-stack-protector -mno-stack-arg-probe -Wall -Wextra -Wno-unused-function \
        -Wl,-e,entry -Wl,--subsystem,console -Wl,--dynamicbase \
        "$src" -lkernel32 -o "$root/lab/probes/bin/$name.exe"
    echo "built lab/probes/bin/$name.exe"
done
