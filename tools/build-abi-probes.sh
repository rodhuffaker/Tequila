#!/usr/bin/env bash
# Rebuilds tests/abi/probes.bin and tests/abi/probes.offsets from
# tests/abi/probes.c using MinGW-w64.
#
# probes.bin is the raw .text of a relocation-free COFF object; probes.offsets
# lists "<symbol> <hex offset into probes.bin>" for each probe function.
# Both are committed so the test suite does not need a cross compiler.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cc="${CC:-x86_64-w64-mingw32-gcc}"
prefix="${cc%gcc}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

"$cc" -O1 -c -fno-asynchronous-unwind-tables -fno-ident -fno-stack-protector \
    -fno-jump-tables -ffreestanding -Wall -Wextra \
    "$root/tests/abi/probes.c" -o "$work/probes.o"

if "${prefix}objdump" -r "$work/probes.o" | grep -q 'IMAGE_REL_'; then
    echo "error: probes.o contains relocations; probes must be self-contained" >&2
    "${prefix}objdump" -r "$work/probes.o" >&2
    exit 1
fi

"${prefix}objcopy" -O binary -j .text "$work/probes.o" "$root/tests/abi/probes.bin"
"${prefix}nm" "$work/probes.o" | awk '$2 ~ /^[tT]$/ && $3 ~ /^probe_/ { print $3, "0x" $1 }' \
    | sed 's/ 0x0*\([0-9a-f]\)/ 0x\1/' | sort > "$root/tests/abi/probes.offsets"

echo "wrote $(wc -c < "$root/tests/abi/probes.bin") bytes, $(wc -l < "$root/tests/abi/probes.offsets") probes"
