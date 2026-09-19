# abi tests

Fixtures for the Win64 calling-convention boundary (`tequila-abi`).

- `probes.c` — Win64 probe functions covering register and stack arguments,
  floating-point and mixed positional slots, `float`/`double` returns,
  by-value and by-pointer structs, hidden struct-return pointers, callbacks,
  variadics, and stack alignment.
- `probes.bin` — the raw `.text` of `probes.c`, compiled by MinGW-w64 (an
  independent Windows x86-64 compiler) into a relocation-free blob.
- `probes.offsets` — `<symbol> <hex offset into probes.bin>` per probe.

The blob and offsets are committed so the suite runs without a cross
compiler. Regenerate them after editing `probes.c` with
`tools/build-abi-probes.sh`; the script refuses to emit a blob that needs
relocations. `tequila-abi`'s own tests load `probes.bin` into executable
memory and call every probe through the trampoline.
