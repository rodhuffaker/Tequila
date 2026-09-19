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
| `MEMORY.ALLOCATE` | `VirtualAlloc` | DOCUMENTED | Reserve/commit split, 64 KiB base granularity, zero-filled pages, size 0 with no address fails, commit-only with no address allocates. INFERRED within it: exact error codes for edge cases (`87` vs `487`); committing already-committed pages keeps contents and changes protection; `MEM_TOP_DOWN` accepted and ignored. Refused as invalid (Windows supports them): guard pages, and anything but `MEM_COMMIT`/`MEM_RESERVE`/`MEM_TOP_DOWN` (`MEM_RESET`, large pages, write watch). `PAGE_WRITECOPY` is refused for private memory, which is documented. |
| `MEMORY.FREE` | `VirtualFree` | DOCUMENTED | `MEM_RELEASE` needs size 0 and a reservation base; `MEM_DECOMMIT` of size 0 at a base decommits the whole reservation; decommitted pages read as zero when recommitted. Error codes for misuse are INFERRED (`487` for an address in no reservation, `87` for a non-base or nonzero size). |
| `MEMORY.PROTECT` | `VirtualProtect` | DOCUMENTED | Old protection is returned through the output pointer, which is checked before anything changes and fails with `998` if bad (INFERRED code). Every page in the range must be committed. |
| `HEAP.CREATE` / `HEAP.DESTROY` / `HEAP.PROCESS` | `HeapCreate`, `HeapDestroy`, `GetProcessHeap` | DOCUMENTED | Maximum size 0 means growable; a fixed heap refuses what does not fit. The process heap cannot be destroyed. Failure codes are INFERRED. A heap handle is the address of the heap's first chunk; Windows returns a pointer to its own heap structure, which programs should not inspect. |
| `HEAP.ALLOCATE` / `HEAP.FREE` / `HEAP.REALLOCATE` / `HEAP.SIZE` | `HeapAlloc`, `HeapFree`, `HeapReAlloc`, `HeapSize` | DOCUMENTED | 16-byte alignment; zero-byte allocations succeed; `HEAP_ZERO_MEMORY`; a failed `HeapAlloc` does not set last-error; a failed `HeapReAlloc` leaves the block intact; `HeapSize` fails with `(SIZE_T)-1`; `HEAP_REALLOC_IN_PLACE_ONLY`. INFERRED: `HeapFree(NULL)` returns TRUE (the documentation calls it undefined; real Windows accepts it); an invalid pointer to `HeapFree` returns FALSE with `87`. |
| `HANDLE.CLOSE` | `CloseHandle` | DOCUMENTED | Closing removes the handle; the object dies with its last reference; a stale or made-up handle fails with `ERROR_INVALID_HANDLE`; closing a pseudo-handle has no effect. INFERRED: a pseudo-handle close returns TRUE, and a protect-from-close handle fails with `6` (Windows may raise `STATUS_HANDLE_NOT_CLOSABLE` under a debugger). Open: `(HANDLE)-1` is both `GetCurrentProcess()` and `INVALID_HANDLE_VALUE`; here it is the pseudo-handle. |
| `HANDLE.DUPLICATE` | `DuplicateHandle` | DOCUMENTED | `DUPLICATE_SAME_ACCESS`, `DUPLICATE_CLOSE_SOURCE` (also closes a protected source), a NULL target only with close-source, a pseudo-handle duplicating into a real handle to the process or thread. INFERRED: requesting more access than the source has is not checked (Windows may refuse); only the current process can be source or target, since no other processes exist. |
| `HANDLE.ATTRIBUTES.GET` / `.SET` | `GetHandleInformation`, `SetHandleInformation` | DOCUMENTED | `HANDLE_FLAG_INHERIT` and `HANDLE_FLAG_PROTECT_FROM_CLOSE`, per handle. INFERRED: pseudo-handles are invalid here; unknown mask bits are ignored. |
| `PROCESS.CURRENT` / `THREAD.CURRENT` | `GetCurrentProcess`, `GetCurrentThread` | DOCUMENTED | `(HANDLE)-1` and `(HANDLE)-2`. |
| `PROCESS.ID` / `THREAD.ID` | `GetCurrentProcessId`, `GetCurrentThreadId` | DOCUMENTED (existence) / INFERRED (values) | Fixed arbitrary values so runs are repeatable; Windows uses small multiples of four. |
| `EVENT.CREATE` / `EVENT.OPEN` / `EVENT.SET` / `EVENT.RESET` | `CreateEvent{A,W}`, `OpenEvent{A,W}`, `SetEvent`, `ResetEvent` | DOCUMENTED | Names are case sensitive and limited to `MAX_PATH`; creating an existing name opens it and sets `ERROR_ALREADY_EXISTS`, ignoring the other arguments; `OpenEvent` of a missing name is `ERROR_FILE_NOT_FOUND`; a name owned by another type is `ERROR_INVALID_HANDLE`; a name is free when its last handle closes. INFERRED: an empty name is unnamed; a successful *named* create sets last-error to 0, an unnamed one leaves it; too-long name is `206`; an unreadable name pointer is `998` (Windows would more likely fault); `SetEvent` without `EVENT_MODIFY_STATE` is `5`. ANSI names are read as Latin-1, not the active code page. No security descriptors exist, so access requests on open are not checked against anything. |
| `ERROR.GET` / `ERROR.SET` | `GetLastError`, `SetLastError` | DOCUMENTED | One value for the whole process until threads exist (TQ17). |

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
| Handle values are nonzero multiples of four starting at four; the most recently freed value is reused first | INFERRED | The observable shape, kept in one place (`WindowsEncoding`); the table itself only knows slots. Whether applications depend on any of it beyond "opaque and nonzero" is unknown. `lab/probes/observe_handles.c` records how Windows reuses values. |
| A handle entry is separate from its object; access and attributes belong to the entry | DOCUMENTED | The object dies when its last reference goes, and references are held by handle entries and by kernel-internal users (the process, later threads). |
| A child created with handle inheritance gets the inheritable handles at the same values | DOCUMENTED | Implemented in the table (`inherit_into`) and tested, not yet wired to process creation, which does not exist. |
| Executable exit status is truncated to 8 bits by the host | Host artifact | Windows exit codes are 32-bit; `tequila run` can only report the low byte. |

## Open: things Tequila does that Windows may not

- **Unrun observation probes.** `lab/probes/observe_handles.c` and
  `observe_memory.c` (built by `tools/build-lab-probes.sh`) report, one
  `key=value` per line, every behavior above that is marked INFERRED or open
  (handle reuse order, pseudo-handle closes, protected closes, duplicating
  with too much access, empty and over-long names, memory misuse codes,
  what committing committed pages does, heap double free). They run on real
  Windows today. They need console output (`GetStdHandle`/`WriteFile`) to run
  on Tequila, which is the next milestone.

- **Memory it did not allocate.** `VirtualProtect`, `VirtualFree` and
  friends only know memory obtained through `VirtualAlloc` and heaps.
  Applied to an image's sections, the stack, or anything else, they fail
  with `ERROR_INVALID_ADDRESS`; Windows would succeed. `VirtualQuery` is not
  implemented at all. Programs that patch their own code, or ask what a
  pointer refers to, will hit this.
- **Heap misuse.** A double free or interior-pointer free returns FALSE
  here. Modern Windows heaps usually detect this as corruption and
  terminate the process (`STATUS_HEAP_CORRUPTION`). Which one an
  application depends on is unknown until observed.
- **Guest memory faults.** Tequila's own reads and writes of guest
  pointers are fault-safe, but a guest that touches an unmapped address
  itself still takes the process down with SIGSEGV; Windows raises
  `EXCEPTION_ACCESS_VIOLATION`, which structured exception handling can
  catch. No SEH exists yet.

- **Truncated images that still run.** A file cut off after its code but
  before the end of its last section maps and runs. Windows probably
  refuses an image whose sections extend past the end of the file. Unknown
  until observed; the loader currently tolerates it.
- **TLS** is refused for both executables and DLLs; Windows supports it.
  This is a missing feature, not a divergence.
