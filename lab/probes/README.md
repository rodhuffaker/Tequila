# Probes

Windows behavioral probes: small, purpose-built programs compiled for
x86-64 Windows and run against both real Windows and Tequila to compare
observable behavior. See docs/BEHAVIOR_MODEL.md (Windows Behavioral Oracle).

## Observation probes

`observe_*.c` *observe*: they perform operations and report what happened,
one `key=0xvalue` line each (a result is followed by `key.error=` with
`GetLastError`), without deciding what is right. `observe.h` is the shared
plumbing. Each line corresponds to something docs/BEHAVIOR_LEDGER.md marks
INFERRED or open.

| probe | covers |
| --- | --- |
| `observe_handles.c` | handle values and reuse, pseudo-handles, invalid/stale/protected closes, `DuplicateHandle` corner cases, named events |
| `observe_memory.c` | `VirtualAlloc`/`VirtualFree`/`VirtualProtect` misuse codes, recommitting, heap corner cases including double free |

Build with `tools/build-lab-probes.sh` (binaries go to `lab/probes/bin/`,
not committed). Run the same executable on Windows and on Tequila and diff
the output. A line that differs is a behavioral difference; a line that
exists only from a Windows run is what turns an INFERRED ledger entry into
WINDOWS_OBSERVED. Record Windows results with the Windows version, build,
probe hash and date (Phase 11), under `lab/oracle/`.

They print through `GetStdHandle` + `WriteFile`, so they run unchanged on
Windows and on Tequila; `tools/record-tequila-probes.sh` records Tequila's
answers in `lab/oracle/tequila/`.
