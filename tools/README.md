# Tools

Development tooling supporting Tequila (corpus indexing, probe
compilation helpers, etc.), added as actual needs arise.

- `build-abi-probes.sh` — rebuilds `tests/abi/probes.bin` and
  `tests/abi/probes.offsets` from `tests/abi/probes.c` with MinGW-w64.
- `build-pe-fixtures.sh` — rebuilds the freestanding executables in
  `tests/pe/` from their `.c` sources with MinGW-w64.
