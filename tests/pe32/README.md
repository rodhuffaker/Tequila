# pe32 fixtures

PE32 (32-bit) counterparts of a couple of `tests/pe/` fixtures, for
`tequila-pe`'s PE32 parser (`PeImage32`) — the groundwork `tequila-abi32`
needs a real loader before it means anything beyond its own tests. Built
by MinGW-w64's 32-bit toolchain (`i686-w64-mingw32-gcc`), the independent
counterpart to the `x86_64-w64-mingw32-gcc` toolchain `tests/pe/` uses.
Sources are the `.c` files; the `.exe` files are committed so tests need
no cross compiler, and are rebuilt with `tools/build-pe32-fixtures.sh`.

PE32's 32-bit cdecl entry symbol is name-mangled with a leading
underscore (`_entry`, not `entry` as PE32+ uses) — the one real build
difference from the `tests/pe/` fixtures beyond the compiler itself.

| fixture | what it checks |
| --- | --- |
| `entry_const32` | the smallest useful PE32 image: headers and section table parse, the entry point lands in a real section |
| `entry_imports32` | a real 4-byte-thunk import table; the parser must agree with `objdump -p`; `tequila-loader32`'s real `ExitProcess` binding |
| `entry_exitthread32` | `tequila-loader32`'s `ExitThread` binding, a different IAT slot than `entry_imports32` |
| `entry_terminateprocess32` | `tequila-loader32`'s `TerminateProcess` binding, whose exit code is its *second* argument, not its first |
| `entry_getcurrentprocessid32` | `tequila-loader32`'s first *ordinary* (resuming) real import, `GetCurrentProcessId`, checked against the real OS process id |
| `entry_getcurrentthreadid32` | `tequila-loader32`'s `GetCurrentThreadId` binding, checked against the real OS thread id (`gettid()`), a different IAT slot and value than `GetCurrentProcessId` |
| `entry_lasterror32` | `tequila-loader32`'s first *stateful* import pair, `SetLastError`/`GetLastError`, sharing one real value across two IAT slots |
| `entry_writefile32` | `tequila-loader32`'s `GetStdHandle`/`WriteFile` binding, delivering a real message to the real OS stdout via `write(2)` |
| `entry_gettickcount32` | `tequila-loader32`'s `GetTickCount` binding, checked against a real wall-clock sandwich bound rather than an exact value |
| `entry_heap32` | `tequila-loader32`'s `VirtualAlloc`/`VirtualFree` and `GetProcessHeap`/`HeapAlloc`/`HeapFree` bindings — writes the first *and* last byte of a full `VirtualAlloc`'d page, and round-trips a value through `HeapAlloc`/`HeapFree`, returning distinct sentinels naming exactly which step failed, if any |
| `entry_fileio32` | `tequila-loader32`'s `CreateFileA`/`ReadFile`/`CloseHandle` bindings, plus `WriteFile` generalized to any real handle — writes a message to a real file, closes it, reopens and reads it back, checking every byte round-tripped |
| `entry_criticalsection32` | `tequila-loader32`'s whole `CRITICAL_SECTION` family — `Initialize(AndSpinCount)`/`Enter`/`TryEnter`/`Leave`/`Delete` — exercised against a struct deliberately pre-filled with `0xFF`, so the zero-check after `Initialize` is a real proof, not a tautology |
| `entry_tls32` | `tequila-loader32`'s TLS/TEB wiring, against a real native PE32 TLS directory — hand-assembled, not compiled (see its own `.s` source's comment for why), via `i686-w64-mingw32-ld`'s real `_tls_used` convention |
| `entry_tlscallback32` | `tequila-loader32`'s TLS callback invocation, with a real non-null `AddressOfCallBacks` — checks the exact stdcall arguments passed (`DllHandle`/`Reason`/`Reserved`) and that the callback runs before `entry()` |
| `entry_fault32` | `tequila-loader32`'s fault-catching (`LoadError::GuestFault`) — a deliberate null-pointer write, checking that the host process survives a real guest `SIGSEGV` instead of dying with it |
| `entry_tlsfault32` | As `entry_fault32`, but with a real TLS directory too — proves fault-catching also survives a fault during an FS-based (TLS) excursion, not just the no-TLS case |
| `entry_seh32` | No TLS directory, but installs two real `fs:[0]` SEH frames before faulting — proves `tequila-loader32`'s `dispatch_seh` actually walks the chain and calls each real handler, in order, with real `EXCEPTION_RECORD`/`CONTEXT` data |
| `entry_sehresume32` | A real SEH frame whose handler patches `CONTEXT->Eip` past the fault and returns `ExceptionContinueExecution` — proves `dispatch_seh` can genuinely resume a guest mid-function with a handler-modified register state, real CPU state (`ecx`/`edx`) and all, not just reach the "a handler asked to resume" point |
| `entry_resources32` | `tequila-loader32`'s `FindResourceA`/`LoadResource`/`SizeofResource`/`LockResource` bindings, against a real `.rsrc` section (`entry_resources32.rc`, embedded by `i686-w64-mingw32-windres`) — one resource found by a numeric id, one by a real (case-insensitively matched) string name, plus one lookup that must come back `NULL` |
| `entry_getprocaddress32` | `tequila-loader32`'s `GetModuleHandleA`/`GetModuleHandleW`/`GetProcAddress` bindings, against this module's own two real exports — found (and actually *called* through the real resulting pointer, not just checked for non-`NULL`) by name, by ordinal, and via `GetProcAddress`'s own `hModule == NULL` "defaults to this module" rule, plus three lookups that must come back `NULL` |
| `entry_rtlunwind32` | `tequila-loader32`'s real two-pass-unwind `RtlUnwind` binding — installs two real `fs:[0]` frames, then calls the real import with `TargetFrame` naming the second: checks the first frame's handler actually ran with `EXCEPTION_UNWINDING` set in a real `EXCEPTION_RECORD`, that the second (`TargetFrame` itself) never ran at all, that `ReturnValue` came back in `EAX`, that `fs:[0]` ends up pointing at exactly the second frame, and that execution resumes normally afterward at all (real `RtlUnwind` resumes at its own call site, never jumping anywhere itself) |
| `entry_resources_w32` | `tequila-loader32`'s `FindResourceW` binding — the real `FindResourceA` counterpart `entry_resources32` already covers, but called with real UTF-16LE (wide) name/type arguments against the same kind of `.rsrc` section (`entry_resources_w32.rc`, identical content to `entry_resources32.rc` — a resource directory's own `Name` entries are always stored as UTF-16 regardless of which of the two calls looks one up) — same id/string/case-insensitive/miss coverage, proving this loader's `resource_id_matches_wide` really is exercised, not just `resource_id_matches` |
| `entry_textconv32` | `tequila-loader32`'s `MultiByteToWideChar`/`WideCharToMultiByte` bindings — a real multi-byte UTF-8 sequence (e-acute) converted including its trailing NUL, a required-size query, an explicit byte count under `CP_ACP`, a full UTF-8 round trip, a too-small destination buffer (must fail with `0`, not truncate), a code point above `0xFF` that must substitute `'?'` under a non-UTF8 target code page with `lpUsedDefaultChar` reporting it, `CP_UTF8`'s own refusal of `lpDefaultChar`/`lpUsedDefaultChar`, and an unsupported code page |
| `entry_oleaut32` | `tequila-loader32`'s `OLEAUT32.dll` bindings — `SysAllocStringLen`/`SysFreeString`/`SysReAllocStringLen` (a real `BSTR`'s own 4-byte length prefix, a `NULL`-source zero-fill, growing and shrinking a `BSTR` in place) and `VariantInit`/`VariantClear`/`VariantCopy` (a real 16-byte zero-fill, freeing a `BSTR` and resetting to `VT_EMPTY`, deep-copying a `BSTR` into a distinct allocation, shallow-copying a plain numeric `VARTYPE`, and a real, documented no-op when source and destination are the same `VARIANT`) |
