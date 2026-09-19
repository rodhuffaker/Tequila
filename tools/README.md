# Tools

Development tooling supporting Tequila (corpus indexing, probe
compilation helpers, etc.), added as actual needs arise.

- `build-abi-probes.sh` — rebuilds `tests/abi/probes.bin` and
  `tests/abi/probes.offsets` from `tests/abi/probes.c` with MinGW-w64.
- `build-pe-fixtures.sh` — rebuilds the freestanding executables in
  `tests/pe/` and the application-DLL graph in `tests/pe/dll/` from their
  `.c` (and `.def`) sources with MinGW-w64.
- `build-lab-probes.sh` — builds the observation probes in `lab/probes`
  into `lab/probes/bin/` (not committed).
- `record-tequila-probes.sh` — runs those probes under Tequila and records
  the output in `lab/oracle/tequila/`: Tequila's current answers, the baseline
  a Windows run is diffed against.
