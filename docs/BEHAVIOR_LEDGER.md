# Behavior Ledger

What each implemented behavior rests on, and what would upgrade it.

The plan's rule is that inference is never silently promoted into
behavioral truth. Evidence classes (see `tequila_runtime::Evidence`):
`DOCUMENTED`, `WINDOWS_OBSERVED`, `MULTIPLE_WINDOWS_OBSERVED`,
`EXISTING_TEST`, `INFERRED`, `APPLICATION_OBSERVED`.

**No reference Windows exists yet**, so nothing here is `WINDOWS_OBSERVED`.
Every entry below is documentation, an existing project's stated behavior,
or reasoning, and an *Open* entry is something Tequila does whose match to
Windows is unknown. The first job of the Windows oracle (TQ12, deferred
until a Windows VM exists) is to turn these into observations, in roughly
this order of doubt.

Registered import behaviors carry their evidence class in code and repeat
it in every trace event (`arguments.evidence`). The rest of this ledger
covers loader and runtime decisions that are not import behaviors.

## Import behaviors

| Behavior | Symbols | Evidence | Notes |
| --- | --- | --- | --- |
| `PROCESS.EXIT` | `kernel32!ExitProcess` | DOCUMENTED | Argument is a 32-bit `UINT`, becomes the exit code. The `kernelbase.dll` alias is INFERRED (modern Windows implements it there; recalled, not checked). |

## Loader and runtime decisions

| Decision | Evidence | Notes / what would settle it |
| --- | --- | --- |
| Static-load `DllMain(ATTACH)` gets non-NULL `lpvReserved` | DOCUMENTED | Microsoft's DllMain docs. The *value* Windows passes is a context pointer; Tequila passes a placeholder `1`, which a DLL must not dereference. |
| `DllMain(DETACH)` at process end gets non-NULL `lpvReserved` | DOCUMENTED | Same page: non-NULL when the process is terminating. |
| DLL names match case-insensitively; `.dll` implied when there is no extension | DOCUMENTED | `LoadLibrary` docs. |
| Forwarder exports are a string in the export directory range, `Dll.Function` or `Dll.#ordinal` | DOCUMENTED | PE format specification. |
| Imports by ordinal use the export's ordinal (`Base` + index) | DOCUMENTED | PE format specification. |
| DLLs initialize dependencies-first, in import-table order | DOCUMENTED (dependency order) / INFERRED (tie-breaking) | The loader "initializes in dependency order" but promises nothing more; the exact order among independent modules is not specified. |
| Dependency cycles initialize in post-order of the walk | INFERRED | Windows tolerates cycles; the exact order is not documented. Probe: two cyclic DLLs logging their `DllMain` order. |
| `DLL_PROCESS_DETACH` runs in reverse of initialization | INFERRED | Commonly described, not checked. |
| A failed `DllMain(ATTACH)` fails the process and detaches the DLLs already attached | INFERRED | That the process fails is documented; that already-initialized DLLs are sent detach, and in what order, is not verified. |
| Detach is also sent after `ExitProcess` and after a guest stopped by an unimplemented import | DOCUMENTED (`ExitProcess`) / Tequila-specific (the stop) | The unimplemented-import stop is Tequila's own mechanism. |
| Application DLLs are searched for beside the executable only | INFERRED | Windows also searches system directories and `PATH`; only the application directory is modeled. |
| A missing export in a present application DLL refuses the process before it runs | INFERRED | Windows reports `STATUS_ENTRYPOINT_NOT_FOUND` at load; the exit status Tequila reports is chosen to match, not observed. |
| A DLL nobody provides is treated as a system module; calling into it stops the guest with `0xC0000139` | Tequila-specific | Windows would fail at load with `STATUS_DLL_NOT_FOUND` (`0xC0000135`). Tequila is lazy because it cannot supply Windows' own DLLs; this is an approximation, not a match. |
| Process entry point is called with `RCX = 0` | INFERRED | Windows passes the PEB address. No PEB exists yet. |
| Section protections follow `IMAGE_SCN_MEM_*`; the header and gaps are read-only; a section with none of R/W/X is readable | INFERRED | Recalled from loader behavior. |
| Guest stack size is `SizeOfStackReserve`, clamped to 64 KiB..64 MiB, with a guard page | INFERRED | The clamp is a safety choice, not Windows behavior. |
| Executable exit status is truncated to 8 bits by the host | Host artifact | Windows exit codes are 32-bit; `tequila run` can only report the low byte. |

## Open: things Tequila does that Windows may not

- **Truncated images that still run.** A file cut off after its code but
  before the end of its last section maps and runs. Windows probably
  refuses an image whose sections extend past the end of the file. Unknown
  until observed; the loader currently tolerates it.
- **TLS** is refused for both executables and DLLs; Windows supports it.
  This is a missing feature, not a divergence.
