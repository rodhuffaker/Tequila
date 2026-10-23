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
| `PROCESS.COMMAND_LINE.GET` | `GetCommandLineA`, `GetCommandLineW` | DOCUMENTED (the call) / Tequila-specific (what the text is) | Returns the same address every time, valid for the process's life, allocated on the process heap the first time either encoding is asked for (Windows keeps it in `RTL_USER_PROCESS_PARAMETERS`; the process heap is close enough to be observably similar and is not a claim about where Windows itself puts it). The text is whatever `tequila run` was given: the image path as invoked, then any arguments after a literal `--`, quoted by `build_command_line` (`crates/tequila-cli/src/run.rs`) so a word containing whitespace or a quote survives a round trip. That quoting, and the matching tokenizer a guest must supply for itself (there is no CRT to do it), are Tequila's own simplified convention, not the documented `CommandLineToArgvW` backslash-doubling algorithm; see `tests/pe/entry_cat.c`. |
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
| `FILE.CREATE` | `CreateFile{A,W}` | DOCUMENTED | The five dispositions; `CREATE_ALWAYS`/`OPEN_ALWAYS` set last-error `183` when the file existed and `0` when it did not, even on success; `CREATE_NEW` on an existing file is `80`; `OPEN_EXISTING` on a missing file is `2`; `TRUNCATE_EXISTING` needs write access; `GENERIC_*` map to file rights; a directory needs `FILE_FLAG_BACKUP_SEMANTICS` (else `5`). INFERRED: a missing directory on the way is `3`, an illegal name `123`, a UNC path `53`, `TRUNCATE_EXISTING` without write access `87`, an unreadable name pointer `998`, a NULL name `3`. **Refused, not modeled** (`ERROR_NOT_SUPPORTED`): `FILE_FLAG_OVERLAPPED`, `FILE_FLAG_DELETE_ON_CLOSE`, and directory handles. Ignored: share modes (no sharing violations exist), security descriptors, the template file. |
| `FILE.READ` / `FILE.WRITE` | `ReadFile`, `WriteFile` | DOCUMENTED | The count pointer is required when `lpOverlapped` is NULL; reading at end of file succeeds with zero bytes; a handle needs read (write) access; a stream read returns what is available, a write completes fully. A non-null `lpOverlapped` is honored even on a handle without `FILE_FLAG_OVERLAPPED`: its `Offset`/`OffsetHigh` give a byte position for an ordinary, blocking positioned read or write (`hEvent` is ignored), exactly as documented for `ReadFile`/`WriteFile` and relied on by real software (SQLite's Windows VFS, among others) to avoid a separate `SetFilePointer` call; see `tests/pe/entry_files.c`. INFERRED: a bad buffer is `998`. |
| `FILE.SEEK` / `FILE.SIZE` / `FILE.SET_END` / `FILE.FLUSH` | `SetFilePointer{,Ex}`, `GetFileSize{,Ex}`, `SetEndOfFile`, `FlushFileBuffers` | DOCUMENTED | A position shared by duplicated handles; seeking past the end is allowed and before the start is `131`; `SetFilePointer` without a high part takes a signed 32-bit distance and clears last-error on success. INFERRED: seeking or sizing a stream is `1`. |
| `FILE.TYPE` | `GetFileType` | DOCUMENTED | Disk, character and pipe types; `0` with `ERROR_INVALID_HANDLE` for a bad handle. NUL reports as a character device (INFERRED). A standard stream reports what the host descriptor is (terminal, file or pipe), as Windows does for redirected handles. |
| `FILE.DELETE` / `FILE.ATTRIBUTES.GET` | `DeleteFile{A,W}`, `GetFileAttributes{A,W}` | DOCUMENTED (existence) / INFERRED (details) | Attributes are only `DIRECTORY` (`0x10`) for directories and `ARCHIVE` (`0x20`) for files: no timestamps, read-only, hidden or system bits. A file that is open can be deleted (Windows refuses without `FILE_SHARE_DELETE`). Deleting a directory is `5`. |
| `DIRECTORY.CREATE` / `.REMOVE` / `.CURRENT.GET` / `.CURRENT.SET` | `CreateDirectory`, `RemoveDirectory`, `Get/SetCurrentDirectory` | DOCUMENTED | An existing name is `183`; a non-empty directory is `145`; `GetCurrentDirectory` with a small buffer returns the size needed including the terminator and writes nothing. The current directory is kept as typed, not canonicalized to the host's case (INFERRED). |
| `STDIO.GET` / `STDIO.SET` | `GetStdHandle`, `SetStdHandle` | DOCUMENTED | `-10`/`-11`/`-12`; an unknown id is `ERROR_INVALID_HANDLE`. The standard streams are handles 4, 8 and 12 (INFERRED); a console program on Windows has small values of its own. Console-only APIs (`WriteConsole`, `ReadConsole`, console modes) are not implemented, so a program that uses them rather than `WriteFile` stops at the missing import. |
| `ERROR.GET` / `ERROR.SET` | `GetLastError`, `SetLastError` | DOCUMENTED | One value per thread; a new thread starts at zero. |
| `THREAD.CREATE` / `THREAD.EXIT` / `THREAD.RESUME` / `THREAD.EXIT_CODE` | `CreateThread`, `ExitThread`, `ResumeThread`, `GetExitCodeThread` | DOCUMENTED | A guest thread is a host thread on its own guest stack; `CREATE_SUSPENDED` and the previous suspend count; the exit code is `STILL_ACTIVE` (259) until it ends; a thread handle is signaled when the thread ends. INFERRED: a stack size of 0 is 1 MiB (Windows uses the image's recorded size); thread ids are small fixed multiples of four. **Not implemented** (an import of these stops the guest with a diagnostic): `SuspendThread`, `TerminateThread`, `SetThreadPriority`, thread contexts, `_beginthreadex`-only APIs, and fibers. |
| `SYNC.WAIT` / `SYNC.WAIT_MULTIPLE` | `WaitForSingleObject{,Ex}`, `WaitForMultipleObjects{,Ex}` | DOCUMENTED | Wait-any takes the first signaled in list order and only that one; wait-all needs every object signaled at once and consumes none until then; `WAIT_TIMEOUT`, `WAIT_ABANDONED_0 + n`, `WAIT_FAILED`; a handle needs `SYNCHRONIZE`; up to 64 handles; wait-all with a duplicate fails with `87`. INFERRED: alertable waits are ordinary waits (no APCs exist); waiting on a file handle is invalid (Windows signals it). |
| `MUTEX.*` | `CreateMutex{A,W}`, `OpenMutex{A,W}`, `ReleaseMutex` | DOCUMENTED | Owned by a thread, recursive, released only by its owner (`ERROR_NOT_OWNER`, `288`); a mutex whose owner ends without releasing is *abandoned* and the next wait acquires it and reports `WAIT_ABANDONED_0`, once. Named objects share one namespace across types (a name of another type is `6`). |
| `SEMAPHORE.*` | `CreateSemaphore{A,W}`, `OpenSemaphore{A,W}`, `ReleaseSemaphore` | DOCUMENTED | Initial count within `0..=maximum`, maximum positive; releasing past the maximum fails with `ERROR_TOO_MANY_POSTS` (`298`) and changes nothing; the previous count is returned. |
| `CRITSEC.*` (TQ69) | `InitializeCriticalSection`, `EnterCriticalSection`, `TryEnterCriticalSection`, `LeaveCriticalSection`, `DeleteCriticalSection` | DOCUMENTED | No `HANDLE`: identified only by the guest address of its `CRITICAL_SECTION` structure, created the first time any of these five names it. Recursive, owned by one thread at a time, released only at a matching `LeaveCriticalSection` for every `Enter`; `EnterCriticalSection`/`LeaveCriticalSection` are documented as never failing on modern Windows, so neither sets last-error or is checked against a caller that never initialized it. Built on the same `KernelMutex` a kernel `Mutex` object uses (`behaviors/sync.rs`), which brings one INFERRED simplification: a thread that exits still holding a critical section releases it (as an abandoned mutex would) instead of leaving every other waiter deadlocked forever, which is what real Windows does for that misuse. **Not implemented**, since nothing has demonstrated a need for them yet: `InitializeCriticalSectionAndSpinCount`, `InitializeCriticalSectionEx`, `SetCriticalSectionSpinCount` (spin counts are accepted as a hint on real Windows and never observably required). |
| `THREAD.SLEEP` / `THREAD.YIELD` / `TIME.TICKS` | `Sleep`, `SleepEx`, `SwitchToThread`, `GetTickCount{,64}` | DOCUMENTED (semantics) / INFERRED (values) | `Sleep(0)` yields; `INFINITE` sleeps until the process ends. Tick counts start at 65,536 ms plus the process's age, so they are never near zero and are monotonic; Windows counts from boot. |
| `CRT.STARTUP`'s `_onexit`, `_cexit`/`_c_exit`, `signal` (TQ70) | `_onexit`, `_cexit`, `_c_exit`, `signal` | DOCUMENTED | `_onexit` always succeeds and returns its argument; `_cexit`/`_c_exit` and `exit` run every registered function once, last registered first (a program may reach either, or both, but the chain runs only the first time); `_exit`/`quick_exit` deliberately do not. `signal` accepts and remembers a handler per signal number (a later call's return value is whatever an earlier one set) but never invokes one: nothing delivers a C signal to guest code. Found bringing up a normally linked (not freestanding) MinGW C++ program, the first to reach this far in `mainCRTStartup`, while scoping C++ exceptions. |
| `CRT.STARTUP`'s `__initenv`, `_fmode`, `_commode` (TQ71) | `__initenv`, `_fmode`, `_commode` | DOCUMENTED | Plain variables `msvcrt.dll` exports, not functions (confirmed with `nm` on this project's own MinGW toolchain's import library: `I`, imported data, not `T`, code) — the first imports Tequila has ever bound to a data address rather than a generated stub (`Registry::register_data`, `imports.rs`). `_fmode` starts at `_O_TEXT` (`0x4000`) and `_commode` at `0` ("do not commit"), Windows' own documented defaults; `__initenv` starts at zero, since `mainCRTStartup` overwrites it itself first. **Not implemented**: a data import nothing has registered still gets the existing function-shaped "unresolved" stub, so a program that dereferences one as data (rather than calling it) crashes oddly rather than getting a clean diagnostic — nothing has demonstrated a need to generalize that yet. |
| `CRT.STREAM`'s `__iob_func` (TQ72) | `__iob_func` | DOCUMENTED | The classic, pre-UCRT accessor for the standard streams: unlike `__acrt_iob_func` (already implemented, one call per stream), the caller computes each stream's own address itself, as `base + index * sizeof(FILE)`, so this needs a cell of the real, classic `struct _iobuf` layout (48 bytes, 8-byte aligned; confirmed against this project's own MinGW headers with `_Static_assert(offsetof(...))`/`sizeof`), not `__acrt_iob_func`'s own Tequila-invented 16-byte stride — a separate cell, since a program may reach either accessor depending on which of its own compiled objects happens to call which. `fwrite` recognizes a stream address from either cell; `stdin` (index 0) is not a writable target through either, matching `__acrt_iob_func`'s existing precedent. Found bringing up a normally linked MinGW C++ program: its own CRT startup object calls this internally regardless of what a user's `#include <stdio.h>` would macro-expand to. |
| `CRT.STREAM`'s `fputc`/`fputs`/`vfprintf`, `_lock`/`_unlock`, `_errno` (TQ73) | `fputc`, `fputs`, `vfprintf`, `_lock`, `_unlock`, `_errno` | DOCUMENTED | `fputc`/`fputs` reach stdout/stderr through `stdio_of` (factored out of `fwrite`'s own check); `vfprintf` formats with the same engine `_vsnprintf` uses and writes the result the same way. `_lock`/`_unlock` are the CRT's own internal locks, by a small integer index whose meaning Tequila does not need to know, each an ordinary `KernelMutex` (recursive, like a critical section) through the shared dispatcher. `_errno` is a zeroed cell per thread; nothing in this codebase sets errno itself yet. Direct `fprintf` is implemented in TQ76 using the checked variadic reader; see below. **Resolved in TQ75**: `wsprintfA/W` declares only two fixed arguments and fetches variadic slots on demand through checked guest reads. The guarded-page fixture runs with and without tracing. Unreadable requested slots return zero with `ERROR_NOACCESS` (Tequila policy, not Windows-verified). |
| `TLS.*` | `TlsAlloc`, `TlsFree`, `TlsGetValue`, `TlsSetValue` | DOCUMENTED | 1088 slots; a new thread sees zero; a successful `TlsGetValue` sets last-error to zero; a freed slot is invalid (`87`) and loses every thread's value. PE image TLS is implemented for startup and dynamically loaded images (TQ60, TQ83), separately from these slots. |
| `REGISTRY.KEY.OPEN` / `.CREATE` / `.CLOSE` / `.DELETE` | `RegOpenKeyExA/W`, `RegCreateKeyExA/W`, `RegCloseKey`, `RegDeleteKeyA/W` | DOCUMENTED (the calls return their error directly, not through `GetLastError`) / Tequila-specific (what exists to open) | A fresh registry starts with only the five predefined roots and nothing under them; there is no copied Windows registry, and nothing persists past the process. `RegCreateKeyEx` creates every missing component along the path, matching its documentation; closing one of the five root pseudo-handles is a documented no-op, since they were never really opened. |
| `REGISTRY.VALUE.GET` / `.SET` / `.DELETE` | `RegQueryValueExA/W`, `RegSetValueExA/W`, `RegDeleteValueA/W` | DOCUMENTED | `REG_SZ`, `REG_EXPAND_SZ` (stored, never expanded — see Open, below), `REG_MULTI_SZ`, `REG_DWORD`, `REG_QWORD` and `REG_BINARY` are modeled; any other type code is refused, not reinterpreted. A `NULL` value name (or, since nothing distinguishes it from one once read, an empty string) means the key's own unnamed default value, unlike a file path, where an absent name is refused. A too-small buffer is `ERROR_MORE_DATA` (`234`) with the needed size reported; a `NULL` data buffer with a non-`NULL` size pointer reports only the size, copying nothing (both documented, and both common two-call idioms real programs use). |
| `RegDeleteKeyEx` on a key with subkeys fails | INFERRED | Documented to fail, but the exact code (`ERROR_ACCESS_DENIED`, `5`) is recalled from widely repeated descriptions, not confirmed against a Windows SDK reference for every version. |
| A value name and a key path component are matched case-insensitively; two spellings reach one key or value | DOCUMENTED | Windows registry names are case-insensitive, like Windows path names. |
| Access rights (`samDesired`) are accepted and recorded on the handle but not enforced | Not implemented yet | No registry operation currently checks a handle's access before acting; every open handle can read and write whatever its key holds. |
| `ENVIRONMENT.GET` / `.SET` | `GetEnvironmentVariableA/W`, `SetEnvironmentVariableA/W` | DOCUMENTED (semantics) / Tequila-specific (starting contents) | A fresh process's environment is empty: no synthesized `PATH`, `TEMP` or `SystemRoot` the way a real process inherits them from its parent, only what `tequila run --env NAME=VALUE` gave it. Names are case-insensitive and keep the spelling they were set with. An unset name is `ERROR_ENVVAR_NOT_FOUND` (`203`); a too-small buffer writes nothing and returns the size needed, counting the terminator; success returns the length without it. A `NULL` value deletes the variable. |
| `ENVIRONMENT.STRINGS.GET` / `.FREE` | `GetEnvironmentStrings`, `GetEnvironmentStringsW`, `FreeEnvironmentStringsA/W` | DOCUMENTED | A snapshot copied onto the process heap: `NAME=VALUE` strings, each NUL-terminated, then an empty string. Tequila orders it by lowercase name so it is deterministic; Windows keeps its block sorted too, though not necessarily by the same rule. The ANSI getter really has no `A` suffix. |
| `ENVIRONMENT.EXPAND` | `ExpandEnvironmentStringsA/W` | DOCUMENTED | `%NAME%` is replaced by the variable's value; an unset name or an unterminated `%` is left exactly as written. The return value counts the terminator, unlike `GetEnvironmentVariable`; a too-small buffer returns the size needed. |
| `SetEnvironmentVariable` refuses an empty name or one containing `=` | INFERRED | `ERROR_INVALID_PARAMETER` (`87`), as widely described; not confirmed against every Windows version. Windows' own hidden `=C:`-style per-drive variables (a leading `=`) are therefore not settable here either. |
| Deleting an unset variable succeeds | INFERRED | `SetEnvironmentVariable(name, NULL)` reports success whether or not `name` was set, as widely described. |
| `WINDOW.CLASS.REGISTER` / `.UNREGISTER` | `RegisterClass{,Ex}{A,W}`, `UnregisterClass{A,W}` | DOCUMENTED | Class names are unique per process and matched case-insensitively. Atoms come from `0xC000..`. A repeated name fails with `ERROR_CLASS_ALREADY_EXISTS` (`1410`), and unregistering a class that still has windows fails with `ERROR_CLASS_HAS_WINDOWS` (`1412`). `hInstance` is recorded but plays no part in lookup, and neither does the application/global class distinction. Registering under an existing global atom is not implemented and is refused. |
| `WINDOW.CREATE` | `CreateWindowEx{A,W}` | DOCUMENTED | Sends `WM_NCCREATE` and then `WM_CREATE`, each with a `CREATESTRUCT` in the window's own encoding (converted when an ANSI call creates a Unicode window, or the reverse). `FALSE` from the first sends `WM_NCDESTROY` and fails the call. `-1` from the second destroys the window and fails the call. An unknown class is `ERROR_CANNOT_FIND_WND_CLASS` (`1407`). |
| `WINDOW.DESTROY` | `DestroyWindow` | DOCUMENTED | `WM_DESTROY` goes to the window and then its descendants, parents first. `WM_NCDESTROY` goes to the descendants and then the window, children first. Messages still posted to a destroyed window are discarded. Destroying another thread's window fails with `ERROR_ACCESS_DENIED` (`5`). |
| `WINDOW.TEXT.GET` / `.SET` | `Get/SetWindowText{A,W}`, `GetWindowTextLength{A,W}` | DOCUMENTED | On the window's own thread these send `WM_GETTEXT` / `WM_SETTEXT` / `WM_GETTEXTLENGTH`. On another thread, the text is read directly. `DefWindowProc` stores the text, taking its initial value from `WM_NCCREATE`'s `lpszName`. Results are truncated to the buffer, always terminated, and count characters without the terminator. |
| `WINDOW.LONG.GET` / `.SET` | `Get/SetWindowLong{,Ptr}{A,W}` | DOCUMENTED / INFERRED (32-bit forms) | Supported indexes are `GWLP_WNDPROC`, `GWLP_HINSTANCE`, `GWLP_ID`, `GWL_STYLE`, `GWL_EXSTYLE` and `GWLP_USERDATA`, plus `GWLP_HWNDPARENT` for reading only. Offsets `0..cbWndExtra` are extra bytes. Anything else, or a value running past the extra bytes, is `ERROR_INVALID_INDEX` (`1413`). Success leaves the last error alone. The 32-bit forms refuse the pointer-only indexes and sign-extend their result. Setting `GWLP_WNDPROC` through an `A` or `W` function makes the window ANSI or Unicode to match. |
| `WINDOW.PROC.DEFAULT` / `.CALL` | `DefWindowProc{A,W}`, `CallWindowProc{A,W}` | DOCUMENTED | `DefWindowProc` handles `WM_NCCREATE` (sets the text, returns `TRUE`), `WM_SETTEXT`, `WM_GETTEXT`, `WM_GETTEXTLENGTH` and `WM_CLOSE` (destroys the window). Every other message returns 0. |
| `WINDOW.QUERY` / `WINDOW.SHOW` | `IsWindow`, `ShowWindow` | DOCUMENTED (results) / Tequila-specific (no messages) | `ShowWindow` changes `WS_VISIBLE`, shows or hides a top-level window's surface, and returns whether the window was visible before. A window that becomes visible, along with its visible children, is invalidated all over (with erasing), so it gets `WM_PAINT`. `WM_SHOWWINDOW`, `WM_SIZE`, `WM_MOVE` and activation are not sent yet. |
| `WINDOW.RECT.GET` / `.ADJUST` | `GetClientRect`, `GetWindowRect`, `IsWindowVisible`, `AdjustWindowRect{,Ex}` | DOCUMENTED (arithmetic) / INFERRED (metrics) | The non-client area follows Windows 10's metrics at 96 DPI: a sizing frame (`WS_THICKFRAME`) is 8 pixels on each side (`SM_CXSIZEFRAME` 4 + `SM_CXPADDEDBORDER` 4); a dialog frame (`WS_DLGFRAME`, part of `WS_CAPTION`) is 3; `WS_BORDER` alone is 1; `WS_EX_CLIENTEDGE` adds 2; a caption is 23 (`SM_CYCAPTION`); `bMenu` adds 19 (`SM_CYMENU`). So `WS_OVERLAPPEDWINDOW` gives (-8, -31, 8, 8). An overlapped window (neither child nor pop-up) always gets `WS_CAPTION`. `CW_USEDEFAULT` places overlapped windows cascading 26 pixels at a time from (26, 26), sized three quarters of the screen (Tequila-specific), and means 0 for children and pop-ups (documented). |
| `SYSTEM.METRICS.GET` / `SYSTEM.COLOR.GET` | `GetSystemMetrics`, `GetSysColor`, `GetSysColorBrush` | INFERRED | The screen size comes from the display host (the headless display reports 1024×768). The frame, border, caption, edge and menu metrics are the values above. Any other index returns 0. System colors are Windows 10's default theme (`COLOR_WINDOW` white, `COLOR_HIGHLIGHT` `#0078D7`, `COLOR_BTNFACE` `#F0F0F0`, …). |
| `PAINT.INVALIDATE` / `.VALIDATE` / `.UPDATE` | `InvalidateRect`, `ValidateRect`, `GetUpdateRect`, `UpdateWindow` | DOCUMENTED / Tequila-specific (region shape) | A window's update region is kept as one bounding rectangle, not a true region, so a `ValidateRect` that does not cover all of it leaves it unchanged. Invalidating a window also invalidates the overlapping parts of its children, unless it has `WS_CLIPCHILDREN` (INFERRED, following `RedrawWindow`'s default). A `NULL` window invalidates every top-level window of the process. `UpdateWindow` sends `WM_PAINT` right away if the window is visible and needs it. `GetUpdateRect`'s `bErase` is not implemented. |
| `WM_PAINT` generation | `GetMessage`, `PeekMessage` | DOCUMENTED / INFERRED (order) | `WM_PAINT` is never queued. It is produced for a visible window of the thread whose update region is not empty, after posted messages and after a pending `WM_QUIT`, and it keeps coming until the window is validated. Parents come before their children. Hidden windows keep their update region but get no `WM_PAINT`. Pending paint counts as queue input for `WaitMessage`/`MsgWaitForMultipleObjects`. |
| `PAINT.BEGIN` / `.END` | `BeginPaint`, `EndPaint`, and `DefWindowProc`'s `WM_PAINT` / `WM_ERASEBKGND` | DOCUMENTED | `BeginPaint` validates the window and returns a DC clipped to the update rectangle. If erasing was asked for, it sends `WM_ERASEBKGND` first, and `fErase` is TRUE only when that returned 0. `DefWindowProc`'s `WM_ERASEBKGND` fills the client area with the class's `hbrBackground` (a `COLOR_*` + 1 value or a brush), returning 0 when there is none. Its `WM_PAINT` is `BeginPaint` + `EndPaint`. `EndPaint` presents the top-level window's frame. |
| `DC.GET` / `.RELEASE`, `GDI.FILL` | `GetDC`, `ReleaseDC`, `FillRect` | DOCUMENTED | A DC draws into its top-level window's frame, offset to the window's client area and clipped to it and to every client area above it. `WS_CLIPCHILDREN`/`WS_CLIPSIBLINGS` exclusion is not implemented, so a parent can draw over its children. `ReleaseDC` presents. `GetDC(NULL)` (the screen) is not implemented. An unknown DC is `ERROR_DC_NOT_FOUND` (`1425`). |
| `GDI.BRUSH.CREATE` / `GDI.PEN.CREATE` / `GDI.STOCK.GET` / `GDI.OBJECT.SELECT` / `GDI.OBJECT.DELETE` | `CreateSolidBrush`, `CreatePen`, `GetStockObject`, `SelectObject`, `DeleteObject` | DOCUMENTED | Solid brushes and pens. `PS_NULL` pens draw nothing; the dashed and dotted styles draw solid (not implemented). The stock objects are the six brushes, the three pens (`WHITE_PEN`, `BLACK_PEN`, `NULL_PEN`) and the stock fonts, which are all Tequila's one font; `DEFAULT_PALETTE` and `DC_BRUSH`/`DC_PEN` return `NULL`. `SelectObject` returns the object of the same kind it replaced. A new DC starts with `BLACK_PEN`, `WHITE_BRUSH`, `SYSTEM_FONT`, black text, a white background and `OPAQUE` mode. Deleting a stock or system-color object is harmless and succeeds. An object deleted while still selected draws as the default. |
| `GDI.LINE` / `GDI.SHAPE` / `GDI.PIXEL` | `MoveToEx`, `LineTo`, `Rectangle`, `SetPixel`, `GetPixel` | DOCUMENTED / INFERRED (wide pens) | `LineTo` draws from the current position up to, not including, its end point, which becomes the current position. A pen wider than 1 draws a square of its width at each point; Windows rounds the ends of a geometric pen. `Rectangle`'s outline is inside the rectangle (right and bottom exclusive) and its inside is filled with the brush; with a null pen the fill is one pixel smaller on the right and bottom (documented). Pixels outside the DC's clip read and write as `CLR_INVALID`. |
| `GDI.DC.STATE` / `GDI.TEXT` | `SetTextColor`, `SetBkColor`, `SetBkMode`, `TextOut{A,W}`, `GetTextExtentPoint32{A,W}` | DOCUMENTED (placement, colors) / Tequila-specific (font) | Text's top-left corner is at (x, y), glyphs in the text color, each cell filled with the background color in `OPAQUE` mode and left alone in `TRANSPARENT`. The count, not a terminator, ends the string. **The font is Tequila's own**: an 8×8 bitmap face (`font8x8`, U+0000–U+00FF; anything else draws as `?`). Windows' fonts are not shipped. Text therefore lands in the right place in the right colors, but its shapes and extents (8 × characters by 8) are not Windows'. `GetTextMetrics`, `DrawText`, `CreateFont` and text alignment are not implemented yet. |
| `DISPLAY.SURFACE.CREATE` / `DISPLAY.PRESENT` (trace events) | — | Tequila-specific | Every top-level window gets a host surface the size of its client area, titled with its text. Tequila draws every pixel itself, in BGRA8, and the host only shows finished frames; the host may frame the surface with its own decorations. A new surface is seeded with the class background before being shown, and a resized host surface scales its previous complete frame until a fresh frame arrives. Each present is traced with a 64-bit FNV-1a hash of the frame, so a trace records exactly what was shown. |
| `WINDOW.PLACE` | `MoveWindow`, `SetWindowPos`, and `CreateWindowEx`'s `WM_SIZE`/`WM_MOVE` | DOCUMENTED / Tequila-specific (z-order) | After `WM_CREATE`, `CreateWindowEx` sends `WM_SIZE` (client size) and then `WM_MOVE` (client origin in the parent's client coordinates). Moving or resizing sends `WM_MOVE`/`WM_SIZE` for what changed, synchronously on the owning thread and as notifications otherwise. A resize invalidates everything if the class has `CS_HREDRAW`/`CS_VREDRAW` for that direction, otherwise only what is newly exposed. `SetWindowPos` honors `SWP_NOMOVE`, `SWP_NOSIZE`, `SWP_SHOWWINDOW` and `SWP_HIDEWINDOW`. Z-order is not modeled, so `hWndInsertAfter` and the other flags change nothing. `MoveWindow`'s `bRepaint` is not honored. `WM_WINDOWPOSCHANGING`/`CHANGED` and `WM_GETMINMAXINFO` are not sent. |
| `DISPLAY.EVENT` (trace event) | the user, through the display host | DOCUMENTED (what each becomes) / INFERRED (sent vs. posted) | The host reports on its own thread. The next guest thread to look at a message queue acts on the report. A resize or move changes the window's geometry and becomes `WM_SIZE`/`WM_MOVE` (plus repainting) for the owning thread. A close request becomes `WM_SYSCOMMAND(SC_CLOSE)`, which `DefWindowProc` turns into `WM_CLOSE`, which it turns into `DestroyWindow`. All of these go to the owning thread as notifications (sent messages nobody waits for). A report that changes nothing, such as the host echoing a size the program set, is ignored. |
| Keyboard messages | `WM_KEYDOWN`/`UP`, `WM_SYSKEYDOWN`/`UP`, `TranslateMessage` → `WM_CHAR`/`WM_SYSCHAR` | DOCUMENTED (layout of `lParam`, which message) / Tequila-specific (source of characters) | Keys go to the focus window, or else the active one, and are dropped if there is neither. The `lParam` holds repeat count 1, the PC scan code, the extended bit, the context bit (Alt), the previous state and the transition state. While Alt is down, and for F10, keys become the `SYS` variants. `TranslateMessage` posts `WM_CHAR`/`WM_SYSCHAR` with the character the *host* said the key typed (the user's own layout, from the display host), in the window's encoding, rather than translating through a Windows keyboard layout. It returns nonzero for every keyboard message. `DefWindowProc`'s `WM_SYSKEYDOWN` with F4 is Alt+F4: `WM_SYSCOMMAND(SC_CLOSE)`. Dead keys, IMEs and `WM_DEADCHAR` are not implemented. |
| Mouse messages | `WM_MOUSEMOVE`, `WM_[LRM]BUTTONDOWN`/`UP`, `WM_MOUSEWHEEL` | DOCUMENTED | A mouse message goes to the window that captured the mouse, or else the deepest visible window under the cursor (the topmost in Z-order of overlapping siblings; see `WINDOW.TREE`), with the cursor in that window's client coordinates (negative or past its edges while captured) and the `MK_*` flags. The wheel goes to the focus window, with 120 per notch and screen coordinates. Double clicks (`CS_DBLCLKS`), non-client mouse messages, `WM_NCHITTEST`, `WM_SETCURSOR`, `WM_MOUSEACTIVATE` and hover/leave tracking are not implemented. |
| Input ordering and routing | `GetMessage`, `PeekMessage` | DOCUMENTED (order) / Tequila-specific (routing time) | Keyboard and mouse messages are retrieved after posted messages and a pending `WM_QUIT`, and before `WM_PAINT`. They are routed one host event at a time as the program retrieves them, so what the program does with one (`SetCapture`, `SetFocus`) decides where the next goes. Windows routes input in its own input thread as it arrives, so the two agree whenever the program keeps up with the user. |
| `INPUT.FOCUS` / `INPUT.ACTIVATE` | `GetFocus`, `SetFocus`, `GetActiveWindow`, `SetActiveWindow`, `GetForegroundWindow`, `SetForegroundWindow`, and `ShowWindow`'s activating commands | DOCUMENTED / Tequila-specific (one set per process) | Activating a top-level window sends `WM_ACTIVATE(WA_INACTIVE)` to the window that was active, then `WM_ACTIVATE(WA_ACTIVE)` to it. `DefWindowProc`'s `WM_ACTIVATE` gives it the focus. `SetFocus` sends `WM_KILLFOCUS` to the old window and then `WM_SETFOCUS` to the new one, activating the new one's top-level window first. `SW_SHOWNORMAL`, `SW_SHOWMAXIMIZED`, `SW_SHOW`, `SW_RESTORE` and `SW_SHOWDEFAULT` activate a top-level window and ask the display for the focus. The host gaining or losing the focus activates or deactivates. Windows keeps focus, activation and capture per input queue (thread); Tequila keeps one set per process, which only differs for programs with windows on several threads. `WM_NCACTIVATE`, `WM_ACTIVATEAPP` and `WA_CLICKACTIVE` are not sent. |
| `INPUT.CAPTURE` / `INPUT.KEY_STATE` / `INPUT.CURSOR` | `SetCapture`, `ReleaseCapture`, `GetCapture`, `GetKeyState`, `GetAsyncKeyState`, `GetCursorPos`, `ScreenToClient`, `ClientToScreen` | DOCUMENTED / INFERRED (key state timing) | Losing the capture sends `WM_CAPTURECHANGED`. `GetKeyState` and `GetAsyncKeyState` both read one key table, updated as host events are routed. The high bit means down and the low bit means toggled, for Caps/Num/Scroll Lock. Windows' `GetKeyState` follows the messages the thread has retrieved; Tequila's is as of the last input routed, which is the same thing given one-at-a-time routing. |
| `TIMER.SET` / `TIMER.KILL`, `WM_TIMER` | `SetTimer`, `KillTimer`, `DispatchMessage` | DOCUMENTED / INFERRED (return values) | `WM_TIMER` is never queued. It is produced after everything else (posted messages, quit, input, paint) for a timer of the calling thread that has fallen due, with `wParam` the timer id and `lParam` its `TIMERPROC`. Taking it makes the timer due one interval later, so a timer that fell behind produces one message, not a backlog. Intervals are clamped to `USER_TIMER_MINIMUM` (10 ms) and `USER_TIMER_MAXIMUM`. Setting an existing timer (same window and id, or the same thread timer) restarts it. A thread timer (`hWnd` NULL) gets a new id (`0x7FF1` upward, Tequila-specific). A window timer returns its id, or 1 for id 0 (INFERRED). `KillTimer` of an unknown timer fails with `ERROR_INVALID_PARAMETER` (INFERRED). `DispatchMessage` calls a `TIMERPROC` instead of the window procedure, even with no window, but only if that timer really has that procedure, so a forged `WM_TIMER` calls nothing (as Windows checks). Timers go with their window and thread. `GetMessage`, `WaitMessage` and `MsgWaitForMultipleObjects` wake when a timer falls due. |
| `WINDOW.TREE` / `WINDOW.ENUM` / `WINDOW.FIND` | `GetParent`, `GetWindow`, `IsChild`, `EnumWindows`, `EnumChildWindows`, `EnumThreadWindows`, `FindWindowA/W` | DOCUMENTED / Tequila-specific (top-level order) | Z-order among children is creation order, first on top: Windows puts a new child at the bottom, which is why dialog tab order is creation order. Top-level windows go newest first, and activation does not reorder them yet. A non-child window made with a parent is owned by it (TQ45): `GetParent` and `GW_OWNER` name the owner, and destroying the owner destroys it first; owned windows do not yet stay above their owner in Z-order. Any other top-level window has neither. `EnumChildWindows` is depth first, and every enumeration stops (returning FALSE) when the callback returns FALSE, skipping windows destroyed along the way. `FindWindow` searches top-level windows, matching the class and the text case-insensitively. |
| `WINDOW.CLASS.GET` / `.SET`, `WINDOW.CONTROL` | `GetClassNameA/W`, `Get/SetClassLong{,Ptr}A/W`, `GetDlgCtrlID`, `GetDlgItem` | DOCUMENTED | Class longs are the `GCLP_*`/`GCL_*`/`GCW_ATOM` indexes and the `cbClsExtra` bytes, shared by every window of the class. The `GCL_CBWNDEXTRA`, `GCL_CBCLSEXTRA` and `GCW_ATOM` indexes are read-only. `GetDlgItem` looks only at direct children, failing with `ERROR_CONTROL_ID_NOT_FOUND` (`1421`). |
| `RESOURCE.SYSTEM.LOAD` / `CURSOR.SET` / `SOUND.BEEP` | `LoadCursorA/W`, `LoadIconA/W`, `SetCursor`, `GetCursor`, `MessageBeep` | DOCUMENTED (results) / Tequila-specific (effects) | The system cursors (`IDC_*`) and icons (`IDI_*`) are distinct handles. An application's own cursor and icon resources are not loaded yet (`ERROR_RESOURCE_NAME_NOT_FOUND`, `1814`). `SetCursor` is recorded and returns the previous cursor (the arrow at first), but the host's pointer shape does not change. `MessageBeep` succeeds silently. |
| `MESSAGE.SEND` | `SendMessage{A,W}`, `SendMessageTimeout{A,W}`, `SendNotifyMessage{A,W}` | DOCUMENTED | A window on the calling thread has its procedure called right away. A window on another thread gets the message queued as a *sent* message, and that thread runs it the next time it looks at its queue (`GetMessage`, `PeekMessage`, `WaitMessage`, or its own wait for a send to be answered). The sender waits, and meanwhile runs messages other threads send *it*, so two threads sending to each other do not deadlock. `WM_SETTEXT`/`WM_GETTEXT` are converted between ANSI and wide when the sender and window differ. `SendMessageTimeout` gives up with `ERROR_TIMEOUT` (`1460`), withdrawing the message if it has not started and discarding its later answer; on the window's own thread the timeout does not apply, and the `SMTO_*` flags have no effect. `SendNotifyMessage` to another thread returns at once. |
| `MESSAGE.REPLY` | `ReplyMessage`, `InSendMessage` | DOCUMENTED | `ReplyMessage` answers the cross-thread message being run now, so its sender resumes early, and the procedure's own return value is then ignored. It returns `FALSE` when there is nothing to answer (a same-thread send included). `InSendMessage` is `TRUE` while running a message from another thread. |
| `MESSAGE.WAIT` | `WaitMessage`, `MsgWaitForMultipleObjects{,Ex}` | DOCUMENTED / INFERRED (wake mask) | Both wait for *new* input: a message posted, or a quit requested, since the thread last looked (`GetMessage`/`PeekMessage`/`WaitMessage`), or a sent message not yet run. `MsgWaitForMultipleObjects` returns `WAIT_OBJECT_0 + nCount` for queue input, and `MWMO_INPUTAVAILABLE` counts input that is merely still there. Every `QS_*` kind of input is treated as one kind, and a wake mask of 0 means the queue never satisfies the wait. Waiting does not mark input seen. |
| Messages sent to a thread that ends are answered 0, and its windows are destroyed silently | INFERRED | A sender blocked on a thread that ends without answering gets 0, as it would on Windows. The thread's windows (and the windows under them) are destroyed without `WM_DESTROY`/`WM_NCDESTROY`, since no window procedure can run on a thread that has gone. The trace records a `WINDOW.THREAD_CLEANUP` event. |
| `MESSAGE.POST` / `.QUIT` | `PostMessage{A,W}`, `PostThreadMessage{A,W}`, `PostQuitMessage` | DOCUMENTED | Messages go to the window owner's queue, and a `NULL` window posts to the calling thread. `PostThreadMessage` needs a thread that already has a queue (one it gets by using any windowing function), otherwise `ERROR_INVALID_THREAD_ID` (`1444`). `HWND_BROADCAST` is not implemented. |
| `MESSAGE.GET` / `.PEEK` | `GetMessage{A,W}`, `PeekMessage{A,W}` | DOCUMENTED / INFERRED (quit ordering) | Posted messages come out in order, filtered by window (`NULL` for all, `-1` for thread messages only) and by message range. `WM_QUIT` ignores the filter and is delivered only once no posted message the filter accepts remains; a second `PostQuitMessage` before then replaces its code. `GetMessage` waits, and wakes on a post from any thread or when the process ends. `MSG.pt` is always (0, 0) since there is no cursor, and `MSG.time` is the post time in `GetTickCount` milliseconds. |
| `MESSAGE.TRANSLATE` / `.DISPATCH` | `TranslateMessage`, `DispatchMessage{A,W}` | DOCUMENTED | There is no keyboard, so `TranslateMessage` translates nothing and returns 0. `DispatchMessage` calls the message's window procedure and returns its result; a thread message (no window) is not dispatched. |
| Window handles are `0x10010` upward in steps of 4, never reused within a run | Tequila-specific | Windows' `HWND`s are opaque and do get reused. These values are fixed only so runs repeat exactly. |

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
| A Windows path is a name in a namespace; a drive letter exists only if it is mapped to a host directory | DOCUMENTED (the concept) / project design | Nothing else about a drive exists: no default `C:` tree, no `Windows` or `Program Files` directories. `tequila run` maps `C:` to the executable's own directory unless `--drive` says otherwise. |
| Both `\` and `/` separate components; `.` and `..` collapse; `..` above the root stays at the root; empty components collapse; trailing dots and spaces are stripped from a name | DOCUMENTED | Win32 path normalization. `\\?\` paths are taken literally, with no normalization. |
| Names in a path are matched case-insensitively against the host, an exact match winning, otherwise the first in name order | INFERRED | Windows compares with its own upcase table; this uses Unicode lowercase. Which of several host names differing only in case Windows would have kept is undefined, since NTFS holds one; the choice here is deterministic, not observed. |
| A file created under a new name keeps the case the guest gave it | INFERRED | Directories on the way keep the host's spelling. |
| Device names (`NUL`, `CON`, `CONIN$`, `CONOUT$`) are recognized as the last component in any directory, with or without an extension; `PRN`, `AUX`, `COM1`-`COM9`, `LPT1`-`LPT9` are recognized and unsupported | INFERRED | Newer Windows versions changed how devices with extensions and in directories are treated. |
| `X:name` on a drive other than the current one is relative to that drive's root | INFERRED | Windows keeps a current directory per drive; only one exists here. |
| A component of more than 255 UTF-16 units is refused; `MAX_PATH` (260) is **not** enforced | INFERRED | Long-path opt-in and manifests are not modeled. |
| The host may not be reached outside an explicitly exposed root: `.`, `..`, `/`, and NUL are refused during path resolution; symlinks are followed only when their targets stay inside a mapped drive or path alias | Security requirement | The CLI recognizes the standard `drive_c/users/*/Documents` symlink in a Wine prefix and exposes its target only at that same guest path. Other symlinks still need an explicit mapping. |
| One dispatcher lock and condition variable guard all waitable state; every change wakes every waiter | Project design | Windows keeps a single dispatcher database. It makes wait-for-all, abandonment and shutdown correct by construction; the cost is waking waiters that go back to sleep. Not a compatibility claim. |
| `ExitProcess` from any thread ends the whole process: waits and sleeps are woken, and each other thread stops at its next call into Tequila | DOCUMENTED (the process ends) / Tequila-specific (how) | Windows terminates the other threads outright. Here a thread that never calls Tequila cannot be reached, and is *abandoned*: see below. |
| When the main thread returns the process ends, its other threads are woken and joined (1 second by default) *before* DLLs get `DLL_PROCESS_DETACH` | DOCUMENTED (order) | Windows ends the threads first, then detaches DLLs. |
| `ExitThread` on the main thread ends the process | INFERRED | Windows lets the process continue while other threads run. |
| Executable exit status is truncated to 8 bits by the host | Host artifact | Windows exit codes are 32-bit; `tequila run` can only report the low byte. |

## Open: things Tequila does that Windows may not

- **Abandoned threads.** A guest thread that never calls into Tequila (a
  compute loop) cannot be stopped when the process ends. The runner reports
  it (`EntryOutcome::abandoned_threads`) and *leaks* the stacks, images,
  stubs and modules it might be executing rather than unmapping them under
  it; the caller must then end the host process. `tequila run` does. Code
  that runs many processes in one host process should treat a non-zero count
  as fatal to that host process.
- **No TEB.** There is no thread environment block, so guest code that reads
  `gs:` (the C runtime, structured exception handling, `__declspec(thread)`)
  faults. Everything here is CRT-free for that reason.
- **Not implemented yet:** critical sections, `Interlocked*` imports (the
  compiler emits these inline), condition variables and slim reader/writer
  locks, timers, alertable waits and APCs, waiting on files and other
  handle types, `WaitOnAddress`, thread pools, and `SuspendThread`.
- **Lifetime of a registry.** A registry is one process. Running an image
  again with the same registry restarts its dispatcher, but its process and
  main-thread objects stay signaled from the first run; make a new registry
  for a new process.

- **Symbolic links.** A host symlink inside a mapped directory can lead
  outside it, and the resolver follows it. Windows has its own links, but
  Tequila's promise is that a drive is *only* its directory. Decide how
  links are treated (refused, or followed only inside the root) before
  running untrusted programs.
- **Sharing and locking.** Share modes, sharing violations
  (`ERROR_SHARING_VIOLATION`), byte-range locks and delete-while-open are not
  modeled, and applications that rely on them (installers, databases) will
  behave differently.
- **Not implemented yet:** directory enumeration (`FindFirstFile`), file
  times and attributes beyond the two above, `GetFullPathName`,
  `GetTempPath`, special folders, `MoveFile`/`CopyFile`, memory-mapped files,
  overlapped I/O, and file handles for directories.
- **Non-UTF-8 host names** are invisible to the guest, and ANSI (`A`)
  names are read as Latin-1, not the active code page.

- **Unrun observation probes.** `lab/probes/observe_handles.c` and
  `observe_memory.c` (built by `tools/build-lab-probes.sh`) report, one
  `key=value` per line, every behavior above that is marked INFERRED or open
  (handle reuse order, pseudo-handle closes, protected closes, duplicating
  with too much access, empty and over-long names, memory misuse codes,
  what committing committed pages does, heap double free). They run on real
  Windows and on Tequila alike; Tequila's current answers are recorded in
  `lab/oracle/tequila/`, so the first Windows run yields a diff immediately.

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
- **Image TLS:** implemented for startup images (TQ60) and dynamic DLLs
  (TQ83); alignment characteristics and DllMain thread notifications remain
  open.

- **Registry keys as objects, not names.** Two independent
  `RegOpenKeyExA` calls on the same path are given two separate kernel
  objects (each its own `ObjectId`, closed independently), unlike a real
  Windows `HKEY`, where they are reference-counted handles to *one*
  object. Values and subkeys are still correctly shared either way, since
  that sharing lives in `tequila_registry::Key` itself rather than in
  object identity — but anything that depended on registry keys being the
  same object (change notifications, `RegNotifyChangeKeyValue`, comparing
  handle-derived identities) would not see that yet.
- **Not implemented yet:** `RegEnumKeyEx`/`RegEnumValue` (enumeration),
  `RegQueryInfoKey`, `RegFlushKey`, `RegLoadKey`/`RegSaveKey`, remote
  registries, `KEY_WOW64_32KEY`/`_64KEY` view redirection, and registry
  security descriptors (access is recorded but never checked). `REG_LINK`
  and other unmodeled value types are refused by `RegSetValueEx` rather
  than stored.
- **`REG_EXPAND_SZ` is never expanded by the registry.** This matches
  `RegQueryValueEx`, which hands the stored string back untouched and
  leaves expansion to the caller's own `ExpandEnvironmentStrings` (now
  implemented, TQ20). `RegGetValue`, which can expand, is not implemented.
- **Nothing persists.** A registry is one process, like a handle table;
  ending the process discards everything written to it. Real Windows
  persists `HKLM`/`HKCU`/etc. across reboots. Whether anything needs that
  before an application demands it is unknown.
- **An empty starting environment.** Windows hands a new process a copy of
  its parent's environment, so real programs routinely find `PATH`,
  `TEMP`, `SystemRoot`, `USERPROFILE` and the rest already set. Tequila
  gives a guest only what `tequila run --env` named, and nothing else;
  whether (and how) to derive a default set from the host is left until
  an application needs one.
- **`%%` in `ExpandEnvironmentStrings` is not special.** It is copied
  through as two `%` characters, not treated as an escape.
- **Not implemented yet:** `GetEnvironmentStringsA` (an alias some SDKs
  declare), `SetEnvironmentStrings{,W}`, and the hidden per-drive current
  directory variables (`=C:=C:\...`).
- **The non-client area is mostly not drawn.** Captions and borders are
  Windows' to paint (`WM_NCPAINT`). Tequila leaves them to the display host's
  own decorations for a top-level window, and leaves them unpainted for a
  child (an edit control draws its own border). Their size still follows
  Windows' metrics. Scroll bars are the exception: they are drawn (TQ52,
  below).
- **Messages about size, position and activation are not sent yet.**
  `CreateWindowEx` sends only `WM_NCCREATE` and `WM_CREATE`. Windows also
  sends `WM_GETMINMAXINFO`, `WM_NCCALCSIZE`, `WM_SIZE`, `WM_MOVE` and, for
  a child, `WM_PARENTNOTIFY`. Destroying a child does not repaint what it
  covered.
- **`GetWindowLongPtr(GWLP_WNDPROC)` returns the procedure itself** even
  when the caller's encoding differs from the window's. Windows returns a
  conversion thunk in that case.
- **Not implemented yet:** `SendMessageCallback`, `InSendMessageEx`,
  `GetQueueStatus`, `PostMessage(HWND_BROADCAST)`, timers,
  hooks, `GetClassLongPtr`/`SetClassLongPtr`, window enumeration and
  hierarchy queries (`GetParent`, `GetWindow`, `EnumWindows`,
  `FindWindow`), and everything to do with painting, input, focus and
  activation.
- **Where a host window appears is the window manager's choice.** Tequila
  asks for the window's client origin as the host window's position and
  then follows wherever the host reports it actually went (a `Moved`
  report). On X11 and Wayland the window manager, not the program, usually
  decides.


## Module and embedded-resource lookup

`MODULE.GET` implements `GetModuleHandleA/W` for the executable (NULL) and
statically loaded application DLLs (case-insensitive name, optional `.dll`).
`RESOURCE.FIND` implements `FindResourceA/W` and `FindResourceExA/W`;
`RESOURCE.LOAD` implements `LoadResource`, `SizeofResource`, `LockResource`
and the obsolete `FreeResource` (FALSE, with no effect on mapped data).
Resource handles identify metadata; loaded resource data remains in its module.
Lookups accept integer IDs, `#decimal` IDs, and case-insensitive names.
The runtime checks resource RVA plus size against the module's mapped extent.

Evidence: DOCUMENTED API contracts from
[FindResourceW](https://learn.microsoft.com/en-us/windows/win32/api/libloaderapi/nf-libloaderapi-findresourcew)
and its linked resource APIs; no Windows oracle observation yet. The guest
fixture `entry_resources` checks resource bytes, names, language selection,
size, module handles, and failure paths through the actual import boundary.

The PE resource parser caps expanded resource trees at 65,536 entries and
1,048,576 total UTF-16 name units, in addition to its recursion-depth limit.
PE strings are limited to 4096 bytes; import and delay-import expansions cap
at 262,144 functions and 16 MiB of names each. Export names and forwarders
share a 16 MiB budget. Import/export descriptor ranges, ordinals, and thunk
RVAs reject 32-bit overflow before mapping file offsets.

Limitations: language zero chooses a neutral entry or the first entry;
nonzero languages require an exact match. This deterministic policy does not
implement Windows thread/user/system locale fallback or MUI satellite files.
Malformed trees are treated as absent. Executable-name and full-path module
lookup are unavailable because the runner supplies neither name nor path;
system behavior adapters are not mapped DLLs and have no module handles.
Resource-specific decoding (menus, dialogs, images), dynamic
library loading, and resource enumeration remain unimplemented.


### String-table resources

`RESOURCE.STRING.LOAD` implements `LoadStringA/W` from mapped RT_STRING
blocks. It checks each counted UTF-16 string against the resource extent,
truncates copies with a terminator, and preserves UTF-16 code units and embedded
NULs. `LoadStringW` with capacity zero writes the mapped string pointer and
returns its length; that pointer lives as long as its module.

Evidence: DOCUMENTED contracts for
[LoadStringW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-loadstringw)
and [LoadStringA](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-loadstringa).
The guest resource fixture covers block boundaries, empty slots, truncation,
ANSI and Unicode copies, embedded NULs, pointer return, and invalid destinations.
A host-side test verifies that truncated or oversized counts cannot read beyond
the resource extent even when adjacent memory is readable.

Limitations: ANSI conversion uses the existing provisional Latin-1 policy,
replacing characters outside that range with `?`, rather than a Windows active
code page. Language selection follows the resource lookup policy above.
Negative capacities and the unsupported ANSI zero-capacity case return zero
with ERROR_INVALID_PARAMETER; these defensive choices are not Windows-observed.

## Menu data and classic resources

`MENU.CREATE`, `MENU.DESTROY`, `MENU.QUERY`, `MENU.ITEM.INSERT`,
`MENU.ITEM.REMOVE`, `MENU.ITEM.STATE`, and `MENU.LOAD` provide process-local
menu trees. Supported entry points: CreateMenu/CreatePopupMenu, DestroyMenu,
IsMenu, AppendMenuA/W, InsertMenuA/W, RemoveMenu/DeleteMenu, GetSubMenu,
GetMenuItemID/Count, GetMenuStringA/W, CheckMenuItem, EnableMenuItem,
GetMenuState, and LoadMenuA/W. Command lookups include submenus; position
lookups address the specified menu. Remove detaches a submenu for reuse;
delete and destroy release its descendants. Resource loading constructs a
fresh tree on every call and validates the entire template before allocation.

Evidence: DOCUMENTED contracts from Microsoft
[menu APIs](https://learn.microsoft.com/en-us/windows/win32/api/_menurc/),
[RemoveMenu](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-removemenu),
[DeleteMenu](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-deletemenu),
and [MENUITEMTEMPLATE](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-menuitemtemplate).
The `entry_menus` guest fixture verifies queries, mutation, nested MENU
resources, independent loads, and destruction through the Win64 ABI.
Model tests exercise cycles and ownership; parser tests exercise truncation.
No Windows oracle observation has been recorded.

Initial menu-data scope (extended below): complete
menu navigation, TrackPopupMenu, MENUITEMINFO adapters,
ModifyMenu, and LoadMenuIndirect remain partially implemented. Class-default
menus load RT_MENU resources when a top-level window is created. MENUEX, bitmaps,
owner-drawn items and layout flags return ERROR_NOT_SUPPORTED. The parser
limits resources to 1 MiB and nesting to 65 levels. Submenus have a single
owner and cycles are rejected; these defensive policies are Tequila-specific.
Duplicate command IDs across different submenus have unspecified lookup order.
Text uses the runtime's existing provisional ANSI conversion; resource
language selection retains the deterministic fallback documented above.

## Attached menu presentation and selection

`MENU.ATTACH` implements SetMenu, `MENU.QUERY` includes GetMenu, and
`MENU.DRAW` implements DrawMenuBar. A non-child window's explicit
CreateWindowEx menu is validated. Replacing or removing a menu leaves the old
tree alive; destroying the window releases the currently attached tree.
Attaching a menu reserves a 19-pixel strip above the client area and reports
the resulting client size. Display-host resize, move and pointer coordinates
account for that strip.

The presenter composites menu pixels over a copy of the client bitmap, so
closing a popup restores the application pixels. Labels, disabled text,
separators, check marks and submenu indicators share one layout with hit
testing. Clicking a bar item opens its popup; clicking an enabled command
sends WM_COMMAND with its low-word identifier and zero lParam. Disabled items
and separators do not dispatch. Clicking outside or pressing Escape closes
the popup, as does loss of host focus. Guest mouse capture bypasses menu input.

Evidence: documented [SetMenu](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setmenu),
[GetMenu](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getmenu),
and [DrawMenuBar](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-drawmenubar)
contracts. The presentation itself is Tequila-specific, not Windows-observed.
The headless `entry_menu_ui` test checks pixels, cancellation restoring client
pixels, disabled items, WM_COMMAND, client mouse coordinates, attachment,
replacement, detachment, geometry and destruction.

Remaining limits: the software menu font/layout is provisional, with no
wrapping, scrolling, or popups outside the host surface. Keyboard and cascade
support is described below. The notification support added below does not yet provide a complete modal
menu loop. TrackPopupMenu and MENUEX remain partially implemented. A menu shared across windows is not modeled with
reference counting; applications should attach a separate loaded menu per
window.


### Menu keyboard navigation and cascades

The interaction state keeps the entire open menu path. Nested popups remain
beside their parents and open to the left when the right edge has insufficient
room. Mouse hover changes the active item and opens submenus immediately.
F10 or an Alt press/release activates the menu bar; arrows traverse enabled
items and skip separators, Home/End select the first/last enabled item, Enter
opens or dispatches, and Escape retreats one level before leaving menu mode.
Left retreats from a nested submenu. Single `&` marks a case-insensitive ASCII
mnemonic; `&&` displays a literal ampersand. Alt+F4/Tab/Space pass through to
the existing system-key path. Key releases consumed by menu mode do not leak
into guest key messages, and repeated F10 does not repeatedly toggle mode.
Open paths are checked against the current menu tree before interaction so a
detached or destroyed submenu cannot dispatch through a stale open path.

Evidence: documented navigation conventions in Microsoft's
[keyboard input guide](https://learn.microsoft.com/windows/win32/learnwin32/keyboard-input)
and [menu-bar navigation guidance](https://learn.microsoft.com/en-us/windows/win32/Controls/cc-faq-iemenubar).
The headless `entry_menu_navigation` fixture checks simultaneous parent/child
popup pixels and a sequence of mouse, keyboard and mnemonic commands. Focused
state tests cover direct bar commands, repeat/release behavior, edge placement,
removed submenus, and escaped ampersands. No Windows oracle comparison yet.

Popup menus are bounded to eight visible rows. Up/Down and Home/End keep the
selected item in that window, and wheel input scrolls the active popup. A
submenu's placement still follows its parent while its own rows scroll.
This keeps large menus inside the host surface and avoids reading or drawing
unbounded resource data during input.

Unknown active-menu characters now send WM_MENUCHAR to the owner. Its
MAKELRESULT action supports MNC_IGNORE, MNC_CLOSE, MNC_SELECT, and
MNC_EXECUTE; selected or executed indices are checked against the current
menu after the callback returns. Callback mutation and window exit are
propagated through the existing synchronous send path.

Limits: mnemonic duplicates choose the first enabled match; Unicode mnemonic
case folding, accelerator tables, delayed submenu opening, mnemonic underlines,
and a full Windows modal menu loop are not implemented. WM_MENUCHAR's exact
Windows character conversion and menu notification ordering still need oracle
comparison.
The open path is limited to 64 levels. Popups have no scrollbar chrome or
off-surface popup windows, and scrolling is limited to the active popup.

`MENU.TRACK` now exposes TrackPopupMenu and TrackPopupMenuEx. Tracking opens
the supplied menu against the owner window's existing host surface and routes
the same mouse, keyboard, notification, and WM_COMMAND paths as an attached
menu. `MENU.INFO` implements the modeled fields of GetMenuItemInfoA/W and
SetMenuItemInfoA/W (state, ID, submenu, and text); `MENU.LOAD` also accepts
LoadMenuIndirectA/W using the validated classic MENU template parser.
ModifyMenuA/W is available through the existing item-state behavior.

These additions are documented API contracts but remain unverified against a
Windows oracle. MENUITEMINFO now stores and returns type, item data, checkmark
bitmaps, item bitmap, state, ID, submenu, and text fields; the bitmap and
owner-draw fields are data only and are not rendered. TrackPopupMenu records
the requested coordinates and enters Tequila's existing per-window interaction
state. TrackPopupMenu converts its screen coordinates to the owner client
surface and renders the tracked root as a popup without reserving the menu bar.
The left/center/right and top/center/bottom alignment flags adjust that
origin using the computed popup extent;
closing the interaction releases its routing state. TrackPopupMenu pumps host
events while the guest call is active, returns zero on cancellation, and
returns the selected command for TPM_RETURNCMD; without that flag it returns a
Boolean success result while dispatching WM_COMMAND. Popup scrollbar chrome
and exact Windows modal-loop edge cases remain open. The committed
`entry_menu_track` guest fixture exercises command selection, Escape
cancellation, and outside-click cancellation through the Win64 ABI; the full
runtime suite passes with that coverage.


### Menu notifications and accelerator tables

Menu transitions synchronously send WM_ENTERMENULOOP, WM_INITMENU,
WM_INITMENUPOPUP, WM_MENUSELECT, WM_UNINITMENUPOPUP and WM_EXITMENULOOP.
Initialization runs before presentation, with no menu, window or input lock
held across guest callbacks. Open paths and command eligibility are checked
again after callbacks. Notifications use the existing cross-thread send path;
callback exits propagate through GetMessage, PeekMessage and WaitMessage.
This is the supported transition sequence, not a complete modal menu loop or
an oracle-verified reproduction of every Windows message ordering detail.

`ACCELERATOR.CREATE/COPY/DESTROY/LOAD/TRANSLATE` implements the A/W variants
of CreateAcceleratorTable, CopyAcceleratorTable, LoadAccelerators and
TranslateAccelerator, plus DestroyAcceleratorTable. In-memory ACCEL entries
use their six-byte Win64 layout; RT_ACCELERATOR uses eight-byte resource
entries and a final-entry marker. Creation copies the caller's entries.
Resource loads cache by module/resource RVA and count loads; destruction
releases the table when that count reaches zero. Tables reset at run start.

Virtual-key translation matches Shift/Ctrl/Alt state exactly; character
translation accepts WM_CHAR/WM_SYSCHAR. A matched command is delivered
synchronously with WM_COMMAND's accelerator high word set to one. Commands
present in an attached menu first receive initialization callbacks, then are
rechecked for removal, disabled state, disabled ancestors, attachment changes,
or window destruction. Callback code may reenter menu APIs or exit the guest.

Evidence: documented
[TranslateAccelerator](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-translateacceleratora),
[ACCEL](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-accel),
[resource layout](https://learn.microsoft.com/en-us/windows/win32/menurc/acceltableentry),
and [table destruction](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-destroyacceleratortable).
`entry_accelerators` covers copies, resource tables, translation and synchronous
callback mutation/destruction. `entry_accelerator_exit` checks ExitProcess
from WM_INITMENUPOPUP. The headless menu test checks transition notifications
and disables an initially enabled item from its initialization callback.

Limits: no system-menu accelerator commands or minimized-window special
key-up translation. ANSI entries use the runtime's provisional character
policy, with no active Windows code-page conversion. Menu-mode input is still
handled before the application message loop, so accelerators competing with
an active menu's mnemonic processing are not modeled. Popups remain clipped
without scrolling; the complete modal-loop behavior remains deferred.

## Dialog boxes (TQ45)

Behaviors: `DIALOG.BOX` (`DialogBoxParam{A,W}`, `DialogBoxIndirectParam{A,W}`),
`DIALOG.CREATE` (`CreateDialogParam{A,W}`, `CreateDialogIndirectParam{A,W}`),
`DIALOG.END` (`EndDialog`), `DIALOG.PROC.DEFAULT` (`DefDlgProc{A,W}`),
`DIALOG.MESSAGE` (`IsDialogMessage{A,W}`), `DIALOG.UNITS`
(`GetDialogBaseUnits`, `MapDialogRect`), `DIALOG.NAVIGATE`
(`GetNextDlgTabItem`, `GetNextDlgGroupItem`), `DIALOG.ITEM`
(`Set/GetDlgItemText{A,W}`, `Set/GetDlgItemInt`, `SendDlgItemMessage{A,W}`),
and `INPUT.ENABLE` (`EnableWindow`, `IsWindowEnabled`).

DOCUMENTED, and checked by `entry_dialog`: the `DLGTEMPLATE`/`DLGTEMPLATEEX`
layouts; that the `DLGPROC` runs first and its return value means
`DWL_MSGRESULT` except for the messages whose result is the value itself;
`WM_INITDIALOG`'s arguments and the focus rule for its result; the
`DWLP_*` offsets; a modal dialog disabling its owner and returning
`EndDialog`'s value; `-1` when a dialog cannot be created; `DS_CENTER`,
`DS_MODALFRAME` and `DS_NOFAILCREATE`; `DM_GETDEFID`/`DM_SETDEFID`'s
`DC_HASDEFID` encoding; `WM_NEXTDLGCTL`; `EnableWindow` returning whether the
window *was* disabled and sending `WM_ENABLE`; `GetDlgItemInt` failing on
overflow or non-digits and its `translated` flag; pop-ups with a parent
being owned, and owners destroying what they own.

INFERRED (recalled or reasoned, not checked against Windows):

- The dialog base units are fixed at 8 by 16 (the system font's classic
  values). Windows derives them from the dialog's font (`DS_SETFONT`); here
  the template's font is parsed and ignored, and no `WM_SETFONT` is sent.
- A template with neither `WS_CHILD` nor `WS_POPUP` gets `WS_POPUP`.
- `DefDlgProc`'s `WM_CLOSE` *sends* `WM_COMMAND(IDCANCEL)` (some
  implementations post it), and sends it even when the dialog has no
  `IDCANCEL` control; it does nothing when that control exists but is
  disabled (Windows beeps).
- Escape sends `IDCANCEL` without checking that the control exists; Enter
  with no default sends `IDOK` only if such a control exists and is enabled.
- A `WM_QUIT` seen by a modal dialog's loop closes it and returns 0 (the
  result `EndDialog` last set) after re-posting the quit.
- `DialogBox` returns `EndDialog`'s value when the program destroyed the
  dialog itself instead (0 unless set).
- Error codes: a malformed template is `87`; an unreadable one `998`; a
  missing owner window `1400`; a missing control `1421`.
- The initial default button is unset (`DM_GETDEFID` is 0) because no
  push button exists to be the default.

Open / not implemented: 
`WS_EX_CONTROLPARENT` and nested dialogs; `DS_CENTERMOUSE`, `DS_SYSMODAL`,
`DS_CONTEXTHELP`; template titles given as ordinals (a picture's resource)
make a control with no text; `WM_ENTERIDLE`; `DialogBox` from another
thread than its owner's; owned windows do not stay above their owner in
Z-order.

## Standard controls (TQ46)

Behaviors: the `STATIC`, `BUTTON` and `EDIT` classes (no import to name
them; they are found by class name as any class is) and
`CONTROL.BUTTON.CHECK` (`CheckDlgButton`, `IsDlgButtonChecked`,
`CheckRadioButton`); `IsWindowUnicode` joins `WINDOW.TREE`.

DOCUMENTED, and checked by `entry_controls`: the `BM_*`, `EM_*` and
`BS_*`/`ES_*`/`SS_*` values; `BM_CLICK`, and that a check box toggles, a
three-state box cycles, an automatic radio button checks itself and
unchecks the rest of its `WS_GROUP` run, and a group box and a disabled
button do not click; that a button is pressed by the mouse going down on it
(taking the focus and capture) and clicked by the mouse going up over it;
`WM_GETDLGCODE`'s values for each; `BM_GETSTATE`'s `BST_PUSHED` and
`BST_FOCUS`; `BM_SETSTYLE` changing a button's type; `EN_UPDATE` before
`EN_CHANGE`, and `EN_CHANGE` after `WM_SETTEXT`; `EM_GETSEL`/`EM_SETSEL`
(including `-1` to select all), `EM_REPLACESEL`, `EM_SETLIMITTEXT`,
`EM_SETREADONLY`, the password character, and the modified flag being
cleared by `WM_SETTEXT`; that a control's parent gets `WM_COMMAND`
with the id, code and handle; that the system classes take the encoding of
the function that created the window; and that Enter in a dialog presses
the focused push button, else the default one, which is the first
`BS_DEFPUSHBUTTON` until `DM_SETDEFID` says otherwise.

INFERRED (recalled or reasoned, not checked against Windows):

- Everything about how a control *looks*: the classic 3-D system colors and
  Tequila's 8x8 font, so widths, heights and the shape of a tick or dot are
  not Windows'. A check box's box is 13 pixels, a radio button's a
  13-pixel circle, with the label 5 pixels from it. The default push
  button's extra black frame, the focus rectangle's dotted pattern and its
  inset are approximations.
- A static control's background is the button-face color always. Windows
  asks the parent (`WM_CTLCOLORSTATIC` and its relatives) and only
  defaults to that; these messages are not sent, so a program cannot
  color a control.
- A text edit's default limit is 32,767 characters; a single-line edit
  control in Windows is documented to hold about 30,000 unless told
  otherwise.
- `EM_GETPASSWORDCHAR` of an `ES_PASSWORD` control is `*` (Windows may
  answer with a bullet under visual styles), and the password character
  masks only the drawing, not the text.
- A key that reaches a control as `WM_CHAR` below space (other than
  backspace and Ctrl+A) does nothing, and Enter does nothing to a
  single-line edit that is not in a dialog.
- A mouse click on an edit control puts the caret at the nearest
  character boundary (a click on the right half of a character is after
  it), and the selection is drawn only while the control has the focus.
- `EN_SETFOCUS` and `EN_KILLFOCUS` are always sent; Windows sends a
  button's `BN_SETFOCUS` and `BN_KILLFOCUS` only with `BS_NOTIFY`, which
  is not implemented and sends neither.
- A disabled edit or read-only edit is drawn with the button-face color.

Open / not implemented: multi-line edit controls (`ES_MULTILINE`
creates one that behaves as single-line), `ES_AUTOHSCROLL`'s absence being
respected (an edit always scrolls), undo, the clipboard (`WM_CUT`,
`WM_COPY`, `WM_PASTE`), double-click to select a word, a blinking caret,
`EM_SETSEL` scrolling into view; `BS_OWNERDRAW` and the other owner-drawn
kinds, `BS_BITMAP`/`BS_ICON`, `BS_PUSHLIKE`, `BS_NOTIFY`, arrow-key
navigation between radio buttons and the "tab onto a radio button checks
it" rule, `WM_CTLCOLOR*`, and mnemonic activation (`&` is hidden, not
underlined, and Alt+letter does nothing); `SS_ICON`, `SS_BITMAP`,
`SS_ETCHED*`, `SS_NOTIFY` and `STM_*`; and `WM_NCPAINT`: the only border
drawn is an edit control's own.

Mouse hit-testing passes through group boxes and static controls without
`SS_NOTIFY` (TQ47): DOCUMENTED for both (they answer `WM_NCHITTEST` with
`HTTRANSPARENT`). Tequila decides this itself when the control is made
rather than by sending `WM_NCHITTEST`, so a program's own window classes
cannot be transparent, and a program that subclasses a control to answer
`WM_NCHITTEST` differently is not obeyed.

## Scroll bars and list boxes (TQ48)

Behaviors: the `SCROLLBAR` and `LISTBOX` classes, and `SCROLL.INFO`
(`SetScrollInfo`, `GetScrollInfo`, `SetScrollPos`, `GetScrollPos`,
`SetScrollRange`, `GetScrollRange`).

DOCUMENTED, and checked by `entry_lists`: the `SBM_*`, `SB_*`, `SIF_*`,
`LB_*`, `LBN_*` and `LBS_*` values; that a scroll bar's largest position
is `max - page + 1` and positions are clamped to the range; that a scroll
bar reports user actions to its parent and does not move itself, the
`SB_THUMBTRACK`/`SB_THUMBPOSITION`/`SB_ENDSCROLL` sequence with the
position in the high word, and `WM_HSCROLL` versus `WM_VSCROLL`; that
`LB_SETCURSEL` does not notify and is refused (`LB_ERR`) for a multiple
list while `LB_SETSEL` is refused for a single one; that only `LBS_NOTIFY`
lists notify; that `LB_FINDSTRING` matches a prefix and wraps and
`LB_FINDSTRINGEXACT` a whole item, both ignoring case; that `LB_ADDSTRING`
on a sorted list places the item and answers its index; and
`LB_ITEMFROMPOINT`'s packed result.

INFERRED (recalled or reasoned, not checked against Windows):

- `LB_SETSEL` and `LB_SETITEMDATA` answer 0 (`LB_OKAY`) on success. The
  documentation says only that an error is `LB_ERR`; 0 is what other
  implementations of the messages, tested against Windows, answer.
- `LB_SETCURSEL` of `-1` (clearing the selection) answers `LB_ERR`.
- An item is 12 pixels high (`LB_GETITEMHEIGHT`), and a scroll bar 16 wide
  with a thumb at least 16 long, as Windows' are at 96 DPI.
- A scroll bar's thumb, with a page of 0, is 16 pixels; and one that has
  nothing to scroll has no thumb and its track does nothing.
- The last page of a list is always full: the first item shown never goes
  beyond `count - visible`. Windows lets a list without
  `LBS_NOINTEGRALHEIGHT` do this too but not all versions agree.
- A selection change from the mouse is told on the button going down (and
  on each item a drag reaches), and only if it changed. Windows may
  notify on the same item again.
- A wheel notch scrolls three lines (the default setting); there is no
  setting to change it. A key that types a letter goes to the next item
  that starts with it, one letter at a time, where Windows collects a
  short run of letters typed in quick succession.
- A list's scroll bar is its window's own (TQ52), shown only while there is
  more than fits, and hidden (rather than shown disabled) when there is not,
  unless `LBS_DISABLENOSCROLL` (not implemented).
- A page-size scroll of a list is one less than fits (for Page Up/Down) and
  a whole page of items for a click in the track.

Open / not implemented: `LBS_OWNERDRAWFIXED` and
`VARIABLE`, `LBS_MULTICOLUMN`, `LBS_USETABSTOPS`, `LBS_NODATA`,
`LBS_WANTKEYBOARDINPUT` and `LBS_DISABLENOSCROLL` (all treated as an
ordinary list); `LB_DIR`, `LB_SETTABSTOPS`, `LB_SETHORIZONTALEXTENT`,
`LB_SETCOUNT`, `LB_SELITEMRANGE` and `LB_SETLOCALE`; drag lists;
double-click detection (`LBN_DBLCLK` is sent for a `WM_LBUTTONDBLCLK` a
program sends, but nothing generates one); auto-repeat while an arrow or
the track is held; `SBS_SIZEBOX`,
`SBS_SIZEGRIP`, `SBS_*ALIGN`, `SBM_ENABLE_ARROWS` (accepted, does nothing)
and `ESB_*`; a scroll bar taking the keyboard focus when clicked; and
`WM_CTLCOLORLISTBOX` and `WM_CTLCOLORSCROLLBAR`.

## Combo boxes (TQ49)

Behavior: the `COMBOBOX` class, in `CBS_SIMPLE`, `CBS_DROPDOWN` and
`CBS_DROPDOWNLIST`. With it every class a dialog template can name by the
predefined atoms exists.

DOCUMENTED, and checked by `entry_combos`: the `CB_*` and `CBN_*` values
and the child identifiers `0x3E8` (the list) and `0x3E9` (the edit
control); that a drop-down combo box's window is only as tall as its box
while `CB_GETDROPPEDCONTROLRECT` gives the height `CreateWindow` was
given; that a drop-down list is a pop-up owned by its combo box, which
holds the mouse while it is down; that an editable combo box's text is its
edit control's and a list one's is its choice; that choosing puts the item
in the edit control and selects all of it; that a combo box without a kind
(`CBS_SIMPLE`, `CBS_DROPDOWN` or `CBS_DROPDOWNLIST`) cannot be created; the
ANSI/Unicode conversion of its string messages; and the order of the
notifications for a choice made with the mouse or Enter: `CBN_DROPDOWN`
when it drops, then `CBN_SELENDOK`, `CBN_CLOSEUP` and `CBN_SELCHANGE` when
something is chosen (the last only if the choice changed), or
`CBN_SELENDCANCEL` and `CBN_CLOSEUP` when the user backs out with Escape,
a click outside, or by leaving it.

INFERRED (recalled or reasoned, not checked against Windows):

- The order `CBN_SELENDOK`, `CBN_CLOSEUP`, `CBN_SELCHANGE` for a choice from
  a dropped-down list. That `CBN_SELCHANGE` comes last is recalled from
  message traces, not from the documentation.
- A box is 20 pixels high with a 2-pixel border and a 16-pixel button;
  Windows derives them from the font.
- The text follows the highlight while a list is dropped down, whether the
  mouse or the keyboard moved it, and Escape puts it back. Windows may leave
  the edit control alone until something is chosen when the mouse hovers.
- Setting the choice from a program (`CB_SETCURSEL`, `CB_SELECTSTRING`)
  puts the text in the edit control without `CBN_EDITCHANGE` or
  `CBN_EDITUPDATE`, which is what typing produces.
- `CB_SETCURSEL` of `-1` empties the edit control and answers `CB_ERR`.
- A dropped-down list is as tall as its items, up to the room the template
  gave it, and never less than a sliver.
- `CBN_SETFOCUS` and `CBN_KILLFOCUS` come from the edit control's own
  focus, and from the combo box itself for a list one.
- With nothing chosen the first press of Down chooses the first item (the
  list box rule, now for list boxes too).
- The pop-up list has no identifier (a non-child window's `hMenu` slot is a
  menu, and an identifier would make room for a menu bar), so it is known
  by its handle, and `GetDlgCtrlID` of it is 0.

Open / not implemented: `CB_GETCOMBOBOXINFO`, `CB_SETMINVISIBLE`,
`CB_SETDROPPEDWIDTH`, `CB_DIR`, `CB_SETHORIZONTALEXTENT`, `CB_SETLOCALE`,
the extended user interface's behavior (`CB_SETEXTENDEDUI` only remembers
what it was given), `CBS_OWNERDRAWFIXED` and `VARIABLE`, `CBS_HASSTRINGS`
and `CBS_AUTOHSCROLL` (an edit control always scrolls), `CBS_NOINTEGRALHEIGHT`
and `CBS_DISABLENOSCROLL`, `CBS_OEMCONVERT`, drawing the pop-up list over the
edge of the screen (it is placed under the box wherever that is), the
mouse wheel changing the choice of a closed combo box, `WM_CTLCOLOR*`, and
`ComboLBox` as a class a program can find by name (the pop-up is a list
box; `FindWindow("ListBox", NULL)` finds it).

## Message boxes (TQ50)

Behavior: `MESSAGE.BOX` (`MessageBoxA`, `MessageBoxW`, `MessageBoxExA`,
`MessageBoxExW`); `STM_SETICON` and `STM_GETICON` on a static control.

DOCUMENTED, and checked by `entry_msgbox`: the button sets of every `MB_*`
type and their ids; `MB_DEFBUTTON1` to `4`; the default button having the
focus and being what Enter presses; that the owner is disabled while the box
is up and enabled after; that a box without a caption is titled "Error"; the
close box and Escape answering `IDCANCEL` for a box with a Cancel button and
`IDOK` for one with only OK, and doing nothing for the others; that an owner
that is not a window fails with `ERROR_INVALID_WINDOW_HANDLE` and 0; that
`MessageBoxEx`'s language is accepted and ignored; and that a box made with
the wide function has a Unicode dialog.

INFERRED (recalled or reasoned, not checked against Windows):

- The box's look and size: a 44-column wrap, buttons 76 by 24, an icon 32
  pixels square drawn as a shape of Tequila's own, margins of 12. Windows
  sizes them from the message font and the screen.
- The icon control's identifier is 20 and the text's is `0xFFFF`. That is
  recalled from window inspectors, not the documentation.
- A box with no owner is modal to nothing else: Windows disables only the
  owner. With `MB_TASKMODAL` and no owner (TQ55) it disables every enabled
  top-level window of the calling thread (owned pop-ups and hidden windows
  included) while the box is up, and enables again only those it disabled,
  so a window that was already disabled stays so. With an owner the flag
  changes nothing.
- The close box of a yes/no or abort/retry/ignore box does nothing (a box
  without a Cancel button has no close box to use, except OK-only); one with
  a Cancel button, including cancel/try/continue, closes with `IDCANCEL`.
  That the box is not simply refused the close, as a disabled close box
  would look, is Tequila's simplification.
- The sound (`MessageBeep`) is not played.

Open / not implemented: `MB_HELP`, `MB_RIGHT`, `MB_RTLREADING`,
`MB_SYSTEMMODAL`, `MB_TOPMOST`, `MB_SERVICE_NOTIFICATION`,
`MB_DEFAULT_DESKTOP_ONLY` and `MB_USERICON` (accepted and ignored);
`MessageBoxIndirect` and `MessageBoxTimeout`; `WM_HELP`; the box being resized
by the user or moved off the center; and the message box class being found by
a name other than `#32770`.

## Menus on dialogs, and the dialog keyboard (TQ51)

DOCUMENTED, and checked by `entry_dialog_keys`: that a dialog template's
`MENU` gives the dialog a menu bar, and that its client area is the
template's rectangle with the bar above it; `SetMenu`, `GetMenu` and
`DrawMenuBar` on a dialog; `WM_COMMAND` from a menu reaching the dialog
procedure; that a dialog is shown by `DialogBox` only if its template says
`WS_VISIBLE`; that the arrow keys go round a group and choose a radio
button they land on, and that a control keeps them if it asks for them in
`WM_GETDLGCODE`; mnemonics (Alt and a letter) pressing a button, toggling a
check box, choosing a radio button, and a label passing the focus on; and
that the chosen radio button is the one Tab stops at.

INFERRED (recalled or reasoned, not checked against Windows):

- Arrow keys on a control that is not a radio button (a push button, a
  check box) only move the focus within its group; they do not press it.
- A mnemonic that appears on several controls takes the first after the one
  with the focus, and pressing it again goes on to the next. Windows does the
  same for buttons; how it treats a static control and a button with the same
  letter is not certain.
- A mnemonic on a group box or a static control moves the focus to the
  next control that can be tabbed to, and does nothing if there is none.
- Alt with a letter that no bar item has, on a window that has a menu, is
  offered to the window first and `WM_MENUCHAR` is sent either way. In
  Windows it is `WM_SYSCHAR`'s default handling that sends `WM_MENUCHAR`, so
  a program that handles the key never sees it.
- Where a mnemonic is both a dialog control's and a menu item's, the control
  wins (TQ54), as in Windows, where the dialog's `IsDialogMessage` sees
  `WM_SYSCHAR` before the default handling that would open the menu. Tequila
  does this at the host level rather than in `WM_SYSCHAR`'s default handling:
  when a window is a dialog and one of its controls has the letter as its
  mnemonic, the menu code leaves the key alone and it goes on to the
  dialog's message loop. So it holds only for a dialog whose loop calls
  `IsDialogMessage` (`DialogBox` does); a modeless dialog whose loop does not
  gets neither the control's nor the menu's mnemonic for that letter.

Open / not implemented: keyboard navigation between the controls of a
nested dialog (`WS_EX_CONTROLPARENT`); a mnemonic that is a plain letter
(without Alt) in a control that wants characters; and accelerator tables in a
dialog's own modal loop, which Windows does not apply either (a program's own
loop calls `TranslateAccelerator`).

## Scroll bars of ordinary windows (TQ52)

Behavior: `WS_VSCROLL` and `WS_HSCROLL`; `SetScrollInfo`, `GetScrollInfo`,
`SetScrollPos`, `GetScrollPos`, `SetScrollRange` and `GetScrollRange` on
`SB_HORZ` and `SB_VERT`; `SCROLL.SHOW` (`ShowScrollBar`, `EnableScrollBar`).

DOCUMENTED, and checked by `entry_winbars` (and by `entry_lists`, whose list
boxes now use the same bars): that a bar is 16 pixels and takes them from
the client area (`GetClientRect`, `AdjustWindowRect`, the surface of a
top-level window being its client area and its bars); that `SetScrollInfo`
shows a bar that has something to scroll, even on a window made without one,
and hides one that has nothing (a page as big as the range, or a range of
nothing) unless `SIF_DISABLENOSCROLL`; that the window gets `WM_SIZE` when
that changes its client area; that a position is clamped to `max - page + 1`;
`ShowScrollBar` for `SB_HORZ`, `SB_VERT` and `SB_BOTH`; the errors for an
invalid window (`1400`) and bar (`87`); that a child's bars are its own; and
that a press on an arrow, on the track or on the thumb becomes `WM_HSCROLL`
or `WM_VSCROLL` for the window (`SB_LINEUP` and its relatives, then
`SB_THUMBTRACK` while a thumb is dragged, and `SB_THUMBPOSITION` and
`SB_ENDSCROLL` on release) without the program seeing the mouse message,
and that the bar does not move until the program says so.

INFERRED (recalled or reasoned, not checked against Windows):

- A shown bar is recorded by its style bit (`GetWindowLong(GWL_STYLE)` shows
  `WS_VSCROLL` while it shows). Windows may keep the style bit and hide the
  bar by other means; programs that test the bit see the same either way
  in the ordinary cases.
- Programs that change the bits themselves with `SetWindowLong(GWL_STYLE)`
  do not get the client area changed: only `SetScrollInfo`, `SetScrollPos`
  with a range, `SetScrollRange` and `ShowScrollBar` do.
- `SetScrollPos` never shows or hides a bar; it only moves the thumb.
- A combo box strips `WS_VSCROLL` from itself (it is for the drop-down
  list), and a control that does not scroll (a button, a static) with
  `WS_VSCROLL` gets a bar that is always disabled.
- The bars are drawn in the classic 3-D colors with a small triangle for
  each arrow, at 16 pixels, whatever the window's size; a thumb is at least
  16 pixels.
- `SB_THUMBTRACK`'s position is the 16 bits `wParam` has room for: a
  program with a range beyond 65,535 must use `GetScrollInfo` with
  `SIF_TRACKPOS`, which reports the position too.

Open / not implemented: auto-repeat while an arrow or the track is held;
keyboard scrolling (the program's own, as in Windows); the mouse wheel
(`WM_MOUSEWHEEL` is the program's); `SetScrollInfo` with `SIF_TRACKPOS` set
(read-only); `GetScrollBarInfo`; the size box in the corner when both bars
show (a plain square is drawn); changing the style bits directly;
scroll bars on a top-level window whose display host draws its own
decorations, beyond the surface's own edge; `ESB_DISABLE_*` on
`EnableScrollBar` (accepted, nothing is drawn differently); and
`WM_NCLBUTTONDOWN` with `HTVSCROLL`/`HTHSCROLL` (the mouse is handled before
the program can see it, so a program cannot forward or refuse the press).

## The Linux display on a real desktop (TQ53)

First run of the exhibits on a real X11 session (a 3840 by 2400 panel at 2x,
`Xft.dpi` 192, GNOME), through `tequila run --display linux`.

Observed, with a screenshot of the window and by using it: the form exhibit
opens as a decorated top-level window with the right title and class
(`tequila`), renders all of its controls correctly, and the pointer works on
it (a click on a list item and on a radio button, made by a person, took
effect at the right controls, so the pointer conversion at 2x is right).
Closing it with the window manager ends the program.

Found, and fixed: the window opened at the program's raw size, 240 by 260
physical pixels, a quarter of the size a person expects on that screen. The
display now scales (see BEHAVIOR_MODEL.md).

INFERRED, and not checked on any desktop but this one: that a fractional
scale factor rounds to a whole number (1.5 gives 2, so a 150% desktop shows
the program a little large); that `ScaleFactorChanged` arrives when a window
is dragged between monitors of different scales; that Wayland behaves like
X11 here (winit is the same, and only X11 was tried).

Keyboard: a person typed into the form's edit control on the real X11
desktop and it worked (reported by the person; nothing automated has
checked it there). An attempt to type into it with synthetic X11 key events
was made while that person was also using the window, so what it showed
proves nothing either way.

Not checked: the mouse wheel, a drop-down list combo box's pop-up on a real
window manager (it is a second top-level window, which a compositor may place
or focus in ways the headless display does not), Alt-key mnemonics and menus
(the window manager may take some Alt combinations), and multi-monitor
setups.

### Mnemonic priority (TQ54)

Alt and a letter goes to the dialog's controls before the menu bar when a
control has that mnemonic, and to the menu otherwise, as described in the
entry under "Menus on dialogs, and the dialog keyboard" above. Checked by
`entry_dialog_keys`: `&Fast` (a control) and the menu's `&File` share a
letter, and Alt+F, injected through the display, presses the control and does
not open the menu, while Alt+H, which only the menu has, still opens Help; the
File menu still works afterwards.

INFERRED: that Windows opens no menu at all for such a key when the loop's
`IsDialogMessage` handles it (the key's `WM_SYSCHAR` never reaches the default
handling); and that a mnemonic on a label or group box, which only moves the
focus, also takes the key from the menu, as here.

## The milestone program: memory DCs, BitBlt, wsprintf (TQ56)

`lab/corpus/tqdraw` (see its README) is a MinGW-built drawing program. What it
needed is now implemented.

DOCUMENTED: `CreateCompatibleDC` makes a memory DC (`DeleteDC` deletes only
those); a bitmap is selected into a memory DC only, the previous one is
returned (a 1 by 1 default bitmap at first), and a bitmap selected into a DC
cannot be deleted. `CreateCompatibleBitmap` makes a bitmap of the given size.
`BitBlt` and `PatBlt` copy or combine by a raster operation; `Ellipse` draws
in the DC's pen and brush; `CheckMenuRadioItem` checks one item of a range and
unchecks the rest; `lstrlen`, `lstrcpy`, `lstrcpyn`, `lstrcat`, `lstrcmp` and
`lstrcmpi` in A and W forms; `wsprintfA/W` supports `%c %C %d %i %u %x %X %s
%S %p %%`, the flags `- + space 0 #`, widths and precisions (also `*`), and the
sizes `h l ll I64`, and writes at most 1024 characters.

INFERRED: a new compatible bitmap is black (Windows: black for a monochrome
DC and for a color one until it is drawn on, as recalled); `lstrcmp` compares
by character rather than by the locale's word sort; a radio item is marked
`MFT_RADIOCHECK` and drawn with the same mark as a check; the raster
operations are the eleven that need no mask, and any other returns
`ERROR_NOT_SUPPORTED`.

Open / not implemented: `StretchBlt`, `MaskBlt`, `PlgBlt`, `SetDIBits`, `GetDIBits`,
`CreateDIBSection`, palettes, `%f`-style conversions in `wsprintf`, `wvsprintf`,
`GetObject` on a bitmap, drawing a bitmap in a menu.

## A program nobody wrote for Tequila: TEB, the C runtime, delay imports (TQ57)

The gaps below describe TQ57's original state. `ProcessParameters` image
path and command line are now implemented in TQ77; see that entry below.

`lab/corpus/winemine` (Wine's Minesweeper, see its README) ran a real person
through the game on the X11 desktop.

DOCUMENTED: a thread has a TEB at `gs:[0]` with `Self` at `+0x30`, the stack
bounds at `+0x08`/`+0x10`, the process and thread ids at `+0x40`/`+0x48` and
the PEB at `+0x60`; the PEB has the image base at `+0x10` and the process heap
at `+0x30`. The C runtime functions behave as Microsoft documents them;
`__stdio_common_vsprintf` and `_vsnprintf` take a `va_list` that is a pointer to
8-byte argument slots. A DIB is a header, a color table for 8 bits or fewer,
and rows padded to 4 bytes, bottom row first unless the height is negative.

INFERRED: the PEB's version fields (Windows 10, build 19045), one processor,
`ExceptionList` -1, no `ProcessParameters`, no `Ldr`, no TLS pointer (`+0x58`
is 0); the TEB's last-error field (`+0x68`) is not kept in step with
`GetLastError`; `rand` is the Microsoft generator (`seed * 214013 + 2531011`,
bits 16 to 30) and its default seed is 1; `getenv` hands out a pointer that is
stable per name; `fwrite` only writes to stdout and stderr; `abort` exits 3;
`GetProcAddress` always fails with `ERROR_PROC_NOT_FOUND`; there is one
monitor whose work area is its whole screen; `RedrawWindow` ignores regions and
`RDW_ALLCHILDREN`; delay-load imports are bound when the image is loaded, not
on first call (so a delay-loaded DLL beside the program is loaded eagerly).

Open / not implemented: `GetProcAddress` for anything; `ProcessParameters`
and `Ldr` in the PEB; TLS through `gs:[0x58]`; SEH through `ExceptionList`;
floating point in `printf`; `LoadImage` of icons and cursors; the wide
`ucrtbase` string functions beyond `wcslen`.

## The clock: wall time, regions, and which language a resource is (TQ58)

`lab/corpus/clock` (Wine's clock) ran on the X11 desktop.

DOCUMENTED: `GetLocalTime`/`GetSystemTime` fill a `SYSTEMTIME`; the format
pictures `d dd ddd dddd M MM MMM MMMM y yy yyyy h hh H HH m mm s ss t tt` and
single-quoted literals; `GetDateFormatW`/`GetTimeFormatW` return the size with
the terminator when the buffer size is 0, and fail with
`ERROR_INSUFFICIENT_BUFFER` when it is too small; a request for a resource in
language 0 ("any") gets the user's language.

INFERRED: the user's language is US English (0x0409), then neutral, then any
English, then the first listed; the default formats are en-US (`M/d/yyyy`,
`dddd, MMMM d, yyyy`, `h:mm:ss tt`) whatever the locale asked for; the local
time zone is the Linux host's (through `localtime_r`); a region is its bounding
box and clips nothing (superseded by TQ64: regions are real); `SetWindowRgn` is accepted and does nothing; every font
is the one built-in font; `SetViewportOrgEx` and `OffsetWindowOrgEx` shift
drawing by their difference and are not applied to queries such as
`GetWindowOrgEx` (not implemented).

Open / not implemented: real regions (`CombineRgn`, `PtInRegion`,
`SelectClipRgn`), window shapes, font selection (`ChooseFontW`, `CreateFont`
metrics, `GetTextMetrics` for other fonts), `ShellAboutW`, locale-specific
formats, `EnumDateFormats`.

## LoadLibrary and GetProcAddress (TQ59, TQ68)

DOCUMENTED: `LoadLibrary` returns the module's handle, and the same one for
every spelling of its name (a path, any case, the extension optional);
`GetModuleHandle` finds a module already loaded; a module that is not there
fails with `ERROR_MOD_NOT_FOUND` (126); `GetProcAddress` returns a callable
address, or NULL with `ERROR_PROC_NOT_FOUND` (127); a name argument below
64 KiB is an ordinal.

INFERRED: Windows' system DLLs have made-up handles (`0x7FF0_0000_0000` plus
64 KiB per DLL that some behavior implements, in name order); a function
looked up in one is the stub an import of it would have used, so it is
exactly as implemented as an import is; a function nothing implements is not
found (a real Windows has more, so a program that finds it there gets NULL
here and must cope); system ordinals are not understood; dynamic modules
are released by FreeLibrary (TQ84), while startup images and system handles
remain pinned; an application DLL's export is
found by name or ordinal, following forwarders through the shared resolver
(TQ82 below);
`LoadLibraryEx`'s flags are ignored.

An application DLL that is not already loaded and is not a system DLL is now
(TQ68) asked of the same provider the static loader itself used
(`ProcessState::provider`, `behaviors/library.rs`'s `load_dynamic`): found,
it and everything it depends on are mapped, their imports bound (application
imports following forwarders, system imports through the same stub table
`GetProcAddress` uses) and `DllMain(DLL_PROCESS_ATTACH)` called for each, in
dependency order, with `lpvReserved` NULL — Windows' own documented
difference between a `LoadLibrary` load and one reached through an import
table (`entry.rs` passes a non-null placeholder for that case). Two
simplifications: an import a run-time load cannot resolve (an application
module that does not export what is asked, or a system symbol with no
behavior implementing it) fails the whole `LoadLibrary` call at once, rather
than deferring to the first call through it the way the static loader does
(there is no per-call stub machinery to manufacture one for on demand here);
and a `DllMain` that returns `FALSE` mid-batch unwinds only what this call
attached, sending `DLL_PROCESS_DETACH` in reverse order, with `lpvReserved`
also NULL (INFERRED: not process termination, so not the non-NULL Windows
documents for that case). TQ81 publishes the batch before attach callbacks
and removes it after unwind on failure, preserving successful nested loads.

Open / not implemented: `GetModuleHandleEx`; a
startup module unloads and FreeLibraryAndExitThread. TQ85 below completes
DllMain thread notifications and dynamic process-termination detach.

## Thread-local storage from the PE TLS directory (TQ60)

DOCUMENTED: each module's TLS directory is a template (`StartAddressOfRawData`
to `EndAddressOfRawData`, then `SizeOfZeroFill` zero bytes); the loader stores
a per-module index where `AddressOfIndex` says; every thread has a copy of each
template, found through the TEB's `ThreadLocalStoragePointer` (`gs:[0x58]`), an
array indexed by that index; the callbacks (a null-terminated array at
`AddressOfCallBacks`) are called with `DLL_PROCESS_ATTACH` before the module's
`DllMain` or the entry point, `DLL_THREAD_ATTACH` on a new thread,
`DLL_THREAD_DETACH` as it ends, and `DLL_PROCESS_DETACH` at exit.

INFERRED: indices are assigned in load order, the executable first, one per
module that has TLS; a thread's callbacks run on that thread, its `THREAD_ATTACH`
before the start routine and its `THREAD_DETACH` after it returns; the main
thread gets no `THREAD_ATTACH` or `THREAD_DETACH`; `PROCESS_DETACH` for every
module runs once, after the main thread returns and before the DLLs'
`DllMain` detach; a directory naming memory outside its image, or asking for
over 16 MiB per thread, refuses the image (`MalformedTls`); copies are freed
when the thread ends.

Open / not implemented: `TlsAlloc` slots living in the TEB's `TlsSlots`;
TQ85 adds DllMain thread notifications; the
alignment `Characteristics` asks for; the `.CRT$XLx` callback arrays (only
the directory's pointer is used).

## Stack unwinding and structured exception handling (TQ61)

DOCUMENTED: an x86-64 function's `RUNTIME_FUNCTION` names an `UNWIND_INFO`
whose codes (push, allocate, set frame register, save register, save XMM,
machine frame) undo its prologue, in reverse, and whose flags say whether it
has a handler (`EHANDLER` to be asked, `UHANDLER` to clean up) and chains to
another; `RtlVirtualUnwind` steps a `CONTEXT` to the caller's and reports the
handler and the establisher frame; an exception is offered to each frame's
handler from the innermost out, each called as `(record, establisher frame,
context, dispatcher context)`; `ExceptionContinueExecution` resumes where it
was raised, `ContinueSearch` goes on; C's `__C_specific_handler` reads a scope
table of (begin, end, filter, continue-at), runs the filter (1 is "handle",
0 "decline", -1 "continue"), and on "handle" unwinds to the frame and
continues at the block; `RtlUnwindEx` runs termination handlers on the way and
continues at the target; `RaiseException` and hardware faults raise the same
way; an exception nothing handles goes to `SetUnhandledExceptionFilter`'s
filter, and then ends the process with the exception's code; vectored handlers
run before frame handlers.

INFERRED: hardware faults map as Linux delivers them (`SIGSEGV` to
`STATUS_ACCESS_VIOLATION` with read, write or execute and the address,
`SIGFPE` to the divide and floating-point statuses, `SIGILL`, `SIGTRAP` to
the breakpoint, `SIGBUS` to a misalignment) and are only exceptions when the
faulting instruction is in a loaded image; the exception's address for a
`RaiseException` is the caller's return address; an unhandled exception is
reported on standard error and ends the process with the code (a Linux exit
status keeps the low byte); the context a handler sees is the frame's own
registers with the volatile ones as they were at the fault (zero for a
`RaiseException`, which cannot know them); a nested exception raised inside a
handler is dispatched afresh, not chained (`EXCEPTION_NESTED_CALL` is never
set); the walk stops at the boundary of a call from the host into the guest,
so an exception raised inside a callback (a window procedure, a thread
routine) is not offered to frames outside it.

Open / not implemented: unwinding out of the middle of an epilogue by decoding
its instructions; dynamic function tables (`RtlAddFunctionTable`); `EHANDLER`
handlers other than C's being tested (C++'s `__gxx_personality_seh0` should
work through `RtlUnwindEx` but has not been run: there is no C++ compiler
here); `EXCEPTION_COLLIDED_UNWIND`; `RtlUnwindEx`'s history table and the
context it is asked to fill in; `__try`/`__finally` termination through
`UHANDLER` for functions with both.

## setjmp and longjmp (TQ62)

DOCUMENTED: `_setjmp` saves the caller's non-volatile registers, its stack
pointer and return address, and returns 0; `longjmp` makes the `_setjmp` return
again with the value (1 if it was 0), from any depth of calls.

INFERRED: the buffer uses the C runtime's `_JUMP_BUFFER` layout (frame, RBX,
RSP, RBP, RSI, RDI, R12..R15, RIP, MXCSR, FP control word, XMM6..XMM15) so a
program that reads it finds what it expects; `longjmp` does not unwind:
termination handlers (`__finally`) of the frames it leaves are not run, where
Windows' does run them; the frame argument of `_setjmp` is stored and ignored.

## Faults at an address outside every image, and stack overflow (TQ63)

INFERRED: a call through a null or wild pointer is an access violation with
`ExceptionInformation[0]` 8 (execute) and the target as the address, raised
with the calling function as the first frame (the caller is found at the top
of the stack, as Windows finds it for a frame with no code); a fault is a
stack overflow (`STATUS_STACK_OVERFLOW`, 0xC00000FD) when its address is
within 64 KiB below the stack's lowest usable address or just above it, or
the stack pointer is already below it; the handler for it, and the filters
it calls, run on the thread's 64 KiB alternate signal stack, not the guest's,
and the program continues on the guest stack at the frame that handled it.
The guard page is not re-armed (there is none to re-arm: a second overflow is
caught the same way).

Open / not implemented: a stack overflow whose handler needs more than the
alternate stack (a deep filter); overflow detection when the frame that
faults is more than 64 KiB below the limit.

## Regions and clipping (TQ64)

DOCUMENTED: a region is a set of pixels; `CreateRectRgn`, `CreateRectRgnIndirect`,
`CreateEllipticRgn(Indirect)`, `CreateRoundRectRgn` and `CreatePolygonRgn`
(`ALTERNATE` is 1, `WINDING` 2) make them, corners given the wrong way round
are swapped; `CombineRgn` with `RGN_AND` (1), `RGN_OR` (2), `RGN_XOR` (3),
`RGN_DIFF` (4) and `RGN_COPY` (5) returns the result's type (`NULLREGION` 1,
`SIMPLEREGION` 2, `COMPLEXREGION` 3, or `ERROR` 0); `OffsetRgn`, `SetRectRgn`,
`PtInRegion`, `RectInRegion`, `GetRgnBox` and `EqualRgn`; a DC's clip region
(`SelectClipRgn`, `ExtSelectClipRgn`, `IntersectClipRect`, `ExcludeClipRect`,
`OffsetClipRgn`, `GetClipRgn`, `GetClipBox`, `PtVisible`, `RectVisible`) keeps
drawing inside it; `SaveDC` returns 1, 2, ... and `RestoreDC` takes a number or
-1; `FillRgn`, `PaintRgn`, `FrameRgn` and `InvertRgn` draw a region.

INFERRED: a pixel is in an ellipse, a rounded rectangle or a polygon when its
center is (the rule `Ellipse` draws by, so a filled ellipse and the same
region agree); an ellipse is `COMPLEXREGION` (many spans), as on Windows;
drawing outside a clip region is undone after the fact (the bitmap is copied
first), so a program that clips a great deal is slow, not wrong; `FrameRgn`
draws the region minus itself shifted in by the frame's width and height on
each side; `SaveDC` keeps the DC's selections, colors, origins, clip and
clip region, and `RestoreDC` does not change which window or surface the DC
is for; `SetWindowRgn` remembers the region for `GetWindowRgn` and shows
nothing (a window is always its rectangle; the display host has no window
shapes); `EqualRgn` is by pixels.

Open / not implemented: `GetRegionData`, `ExtCreateRegion`, `CreatePolyPolygonRgn`,
`FrameRgn` with a brush pattern, non-rectangular windows, clip regions on
printer DCs, `SelectClipPath`, and mapping modes other than `MM_TEXT` (the
region functions take device units).

## Fonts, text and device capabilities (TQ65)

DOCUMENTED: `CreateFont`/`CreateFontIndirect` describe a font by height
(negative: character height; positive: cell height; 0: default), width,
weight, italic, underline, strike-out, charset and face; `GetTextMetrics`
(`TEXTMETRICA` 56 bytes, `TEXTMETRICW` 60) reports its height, ascent, descent,
leading, average and maximum character width, weight and the style flags;
`GetTextExtentPoint32` is the size of a string; `TextOut` and `ExtTextOut` draw
at a point placed by `SetTextAlign` (`TA_RIGHT`, `TA_CENTER`, `TA_BOTTOM`,
`TA_BASELINE`, `TA_UPDATECP`), `ETO_OPAQUE` fills the rectangle first and
`ETO_CLIPPED` clips to it; `DrawText` breaks lines at newlines and, with
`DT_WORDBREAK`, at spaces; `DT_SINGLELINE` makes breaks spaces and enables
`DT_VCENTER` and `DT_BOTTOM`; `DT_CALCRECT` measures without drawing; `&x`
underlines `x` and `&&` is `&` unless `DT_NOPREFIX`; `DT_EXPANDTABS`;
`DT_END_ELLIPSIS`; `GetObject` returns a `LOGFONT`, `BITMAP`, `LOGBRUSH` or
`LOGPEN`, or the size needed for a NULL buffer; `MulDiv` rounds to nearest, and
returns -1 for a zero divisor or a result that does not fit.

INFERRED: Tequila has one typeface (an 8 by 8 bitmap face); a created font is
that face stretched (nearest neighbor) to a cell of the font's advance by its
height; a negative height of `h` gives a cell of `1.2 * |h|` rounded (13
gives 16), an ascent of four fifths of the cell, an internal leading of the
difference; a width of 0 is half the cell; the face is monospaced, so every
character advances the same; bold widens the advance a little and draws each
pixel twice, italic slants by a quarter of the row's distance from the
baseline, underline is at the ascent plus 1 and strike-out at the middle;
the stock fonts (`GetStockObject`, and a DC's default) are the face as it is,
8 by 8, so all earlier drawing is unchanged; `GetTextFace` returns the face
asked for ("System" for the stock fonts) though no other face exists;
`GetTextMetrics` says fixed pitch, `FF_MODERN` and 96 by 96 aspect; the
character range is 0x20..0xFF (A) or 0x20..0xFFFF (W), default `?`, break
space; the display is 96 dpi, 32 bits and 1 plane, the size of the screen,
with the raster capabilities `BITBLT | BITMAP64 | DI_BITMAP | DIBTODEV |
STRETCHBLT` (the last two are not all implemented); `SetMapMode` accepts any
mode and the DC stays `MM_TEXT`; `DrawTextEx` ignores its parameters (margins,
tab length).

Open / not implemented: other typefaces and real glyph shapes; kerning and
proportional widths; `ExtTextOut`'s `dx` spacing and `ETO_GLYPH_INDEX`;
`GetTextExtentExPoint`, `GetCharABCWidths`, `GetKerningPairs`;
`EnumFontFamilies`, `EnumFonts`, `ChooseFont`; `SetTextCharacterExtra`,
`SetTextJustification`; `DT_PATH_ELLIPSIS` and `DT_WORD_ELLIPSIS` behave as
`DT_END_ELLIPSIS`; `DT_EDITCONTROL`, `DT_RTLREADING`; rotated text
(escapement); other mapping modes; `AddFontResource`; `CreateFont`'s
precision and quality arguments (ignored).

## More GDI: figures, frames, RECTs and bitmaps in memory (TQ66)

DOCUMENTED: `SetRect`, `SetRectEmpty`, `CopyRect`, `InflateRect`, `OffsetRect`,
`IsRectEmpty`, `EqualRect`, `PtInRect` (right and bottom are outside; the
`POINT` is passed by value), `UnionRect` (an empty rectangle adds nothing) and
`SubtractRect` (the first unchanged unless the result is still a rectangle);
`GetBkColor`, `GetTextColor`, `GetBkMode`, `GetROP2` (default `R2_COPYPEN`),
`GetPolyFillMode` (default `ALTERNATE`), `GetStretchBltMode` (default
`BLACKONWHITE`) and their `Set` functions returning the previous value;
`Polygon` fills with the brush and outlines with the pen (`WINDING` by
`SetPolyFillMode`), `Polyline` draws through its last point, `PolylineTo`
starts at and moves the current position, `PolyPolygon`, `RoundRect`, and
`Arc`, `Pie` and `Chord` go counterclockwise from the ray through the start
point to the ray through the end point (the same points make the whole
ellipse); `InvertRect`, `FrameRect` (one pixel), `DrawFocusRect` (dotted, by
inverting: drawing it twice removes it), `DrawEdge` with `BF_ADJUST` shrinking
the rectangle; `StretchBlt` (a negative width or height on one side and not
the other mirrors), `StretchDIBits`, `SetDIBitsToDevice`, `GetDIBits` (with a
NULL buffer the header is filled in), `SetDIBits`, `CreateDIBitmap`
(`CBM_INIT`), `CreateBitmap`, `CreateDIBSection` (the pointer is the pixels).

INFERRED: `SetROP2` is remembered and not applied to drawing; `SetBrushOrgEx`
is accepted and ignored; stretching picks the nearest source pixel whatever
`SetStretchBltMode` says (no halftone); a stretch whose destination width is
negative covers the pixels to the left of `x`; the 3-D edge colors are the
system colors (`COLOR_BTNHIGHLIGHT`, `COLOR_3DLIGHT`, `COLOR_BTNSHADOW`,
`COLOR_3DDKSHADOW`) in the classic arrangement, the middle `COLOR_BTNFACE`;
`DrawFrameControl` draws push buttons, check boxes, radio buttons, the scroll
bar arrows and the caption close, minimize and maximize buttons in Tequila's
own shapes; a pixel of an arc is on the ellipse through the centers of the
pixels along its edge; a DIB section is 24 or 32 bits, its memory is on the
process heap and is never freed, and it is loaded into the bitmap before any
GDI call reads or draws on it and stored back after (so a program that writes
its memory and then calls GDI sees its writes, and one that calls GDI and then
reads its memory sees the result); `GetDIBits` returns 24 or 32-bit rows only.

Open / not implemented: `CreateDIBSection` with 1 to 16 bits per pixel or a file
mapping, `GetDIBits` with a color table, `DIB_PAL_COLORS`, palettes,
`PlgBlt`, `MaskBlt`, `TransparentBlt`, `AlphaBlend`, `GradientFill`,
`PolyBezier`, `ArcTo`, `AngleArc`, `FloodFill`, `ExtFloodFill`, brush patterns
(`CreateHatchBrush`, `CreatePatternBrush`), dashed and dotted pens, `SetROP2`
modes on lines, `DrawIcon`, `DrawState`, `DrawFrameControl` types other than
the ones above, and `GetBitmapBits`/`SetBitmapBits`.

## Brush patterns and pen styles (TQ67)

DOCUMENTED: `CreateHatchBrush` (`HS_HORIZONTAL` 0, `HS_VERTICAL` 1,
`HS_FDIAGONAL` 2, `HS_BDIAGONAL` 3, `HS_CROSS` 4, `HS_DIAGCROSS` 5) draws its
lines in the color given and, where the DC's background mode is `OPAQUE`, the
gaps in the background color, and leaves them alone when it is `TRANSPARENT`;
`CreatePatternBrush` copies the bitmap, so the brush outlives it;
`CreateDIBPatternBrushPt`, `CreateBrushIndirect` (`BS_SOLID`, `BS_NULL`,
`BS_HATCHED`, `BS_PATTERN`), `SetBrushOrgEx`/`GetBrushOrgEx` (a pattern starts
at the brush origin, relative to the window's client area); `CreatePenIndirect`
and `ExtCreatePen`; `GetObject` on a brush is a `LOGBRUSH` (`BS_HATCHED` with
the style, or `BS_PATTERN`).

INFERRED: a hatch is 8 pixels apart with its lines at x or y 4, the diagonals
through (0,0) and (7,0); a pattern tiles every pixel of the bitmap, not only 8
by 8; a brush is a pattern under `FillRect`, `Rectangle`, `Ellipse`,
`Polygon`, `PolyPolygon`, `RoundRect`, `Pie`, `Chord`, `FillRgn`, `PaintRgn` and
`PatBlt`, and elsewhere is its first non-transparent color; a pattern is
painted through a mask of the shape's inside, so patterned drawing costs a
bitmap's worth of work per shape; the dash patterns for a 1-pixel pen are
`PS_DASH` 9 on 3 off, `PS_DOT` 3 and 3, `PS_DASHDOT` 9 3 3 3, `PS_DASHDOTDOT`
9 3 3 3 3 3 (Windows' own lengths were not checked), the pattern restarting at
each `LineTo` and carried along a `Polyline`; dashed pens apply to `LineTo`,
`Polyline` and `PolylineTo` only: rectangles, ellipses, arcs and polygon edges
draw solid; `PS_INSIDEFRAME` and `PS_USERSTYLE` are solid; a pen's width above 1
makes each dash a square of that size.

Open / not implemented: dashed edges on figures, `PS_USERSTYLE` dashes,
geometric pens' ends and joins, brushes from `CreateDIBPatternBrush` (a global
handle), `SelectClipPath`, a monochrome pattern bitmap taking the text and
background colors, and `GetObject` returning the bitmap handle of a pattern
brush.

## Direct CRT stream formatting (TQ76)

`CRT.FORMAT` now binds `fprintf` with two fixed arguments and consumes
additional arguments only when requested by the shared formatter. It uses
the same stdout/stderr stream identification and integer/string conversions
as `vfprintf`. Success returns the byte count; stream or formatting-read
failure returns a negative value. See Microsoft's
[`fprintf` reference](https://learn.microsoft.com/en-us/cpp/c-runtime-library/reference/fprintf-fprintf-l-fwprintf-fwprintf-l?view=msvc-170).

Tequila-specific policy: unreadable argument slots or the argument limit
fail before output, rather than substituting zero. `vfprintf` now shares
this policy and checks address arithmetic for overflow. These invalid-call
results have not been measured on Windows. Floating-point conversions,
locale behavior, and arbitrary FILE streams remain unsupported.

The `entry_format` fixture calls the actual CRT import, crosses the register
and stack argument boundary, checks stdout/stderr and return counts, and
places unused or requested stack arguments in an inaccessible page. Both
traced and untraced CLI runs check that failed calls produce no output.

## PEB startup parameters (TQ77)

Evidence: DOCUMENTED layout and field meanings, checked against the local
MinGW x64 headers; no Windows oracle run yet. Microsoft's
[PEB reference](https://learn.microsoft.com/en-us/windows/win32/api/winternl/ns-winternl-peb)
exposes `ProcessParameters`; its
[parameter structure](https://learn.microsoft.com/en-us/windows/win32/api/winternl/ns-winternl-rtl_user_process_parameters)
exposes `ImagePathName` and `CommandLine`. The
[UNICODE_STRING contract](https://learn.microsoft.com/en-us/windows/win32/api/ntdef/ns-ntdef-_unicode_string)
defines lengths in bytes, excluding a terminator from `Length`.

Implemented: a shared process-lifetime parameter prefix with those two
UTF-16 descriptors. Tequila policy: command-line buffer sharing with
`GetCommandLineW`, exact caller-supplied image-path spelling (empty by
default for embeddings), zero reserved fields, and rejection of lengths
that cannot fit the descriptor. TQ78 adds CLI drive-mapped image paths;
additional internal parameter fields remain unimplemented. The guarded limits and
Unicode CLI fixture are described in the behavior model's TQ77 entry.

## Image-path namespace mapping (TQ78)

Tequila-specific policy: the CLI publishes an absolute Windows drive path
for an image under a mapped host directory. Canonical host containment,
longest matching root, and drive-letter tie breaking make the choice
deterministic. No mapping, invalid roots, or a name changed/rejected by the
Windows path parser yields an empty image-path descriptor, without creating
implicit drives. The original command line is preserved. These policies
are exercised through the CLI and a guest `CreateFileW`/`ReadFile` round
trip, not claimed as Windows oracle observations.

## Module filenames (TQ79)

`MODULE.FILENAME` implements `GetModuleFileNameA/W` for the executable
(NULL or its image base) and mapped application DLL handles. Success
returns the encoded length excluding the terminator and preserves last
error. Insufficient capacity returns the capacity, terminates within the
buffer, and sets 122; zero capacity returns zero with 122. This follows the
modern [Microsoft contract](https://learn.microsoft.com/en-us/windows/win32/api/libloaderapi/nf-libloaderapi-getmodulefilenamew).
Invalid handles return zero with 6; missing provider path metadata returns
zero with 126; unwritable output returns zero with 998 (Tequila policies).
The A form retains the existing single-byte encoding and `?` replacement.
System behavior handles do not identify mapped files and have no filename.

Module providers can supply a guest path independently of bytes. The CLI's
directory provider uses the mapped image directory and the actual DLL
filename's casing; unnamed/in-memory providers may omit it. Static and
dynamic load records retain the path. No extra host search paths or fake
system DLL files are introduced. The parameter fixture checks Unicode and
buffer boundaries; `app_module_names` checks both loader paths and reopens
the returned DLL filenames. Visibility during dynamic DllMain is addressed by TQ81 below.

## The PEB loader list (TQ80)

Evidence: not in Microsoft's own headers. MinGW's `winternl.h` names only
`PEB_LDR_DATA::InMemoryOrderModuleList` and `LDR_DATA_TABLE_ENTRY::
{InMemoryOrderLinks, DllBase, FullDllName, TimeDateStamp}`, leaving the rest
as anonymous `Reserved` bytes. The fuller x64 layout implemented here — the
other two module lists, and a module's entry point, size and base name — is
well established by public reverse-engineering references (for example,
ReactOS's `ldrtypes.h` and the layout `windbg`'s `dt` shows against a real
`ntdll.dll`), not by a Microsoft header or a Windows oracle run. It is
cross-checked against the toolchain's own header regardless: every field
claimed below sits exactly inside one of that header's `Reserved` regions,
whose sizes only add up if the claimed offsets are right (see `app_ldr.c`'s
own static assertions, against both a hand-written struct and, where named,
`winternl.h` itself).

Implemented: `PEB.Ldr` (`+0x18`) points to a `PEB_LDR_DATA` with
`InLoadOrderModuleList` (`+0x10`), `InMemoryOrderModuleList` (`+0x20`, the
one MinGW names) and `InInitializationOrderModuleList` (`+0x30`), each a
circular, doubly-linked `LIST_ENTRY` of every module in `ProcessState::
modules` (the executable, then application DLLs): `LDR_DATA_TABLE_ENTRY`'s
`InLoadOrderLinks`/`InMemoryOrderLinks`/`InInitializationOrderLinks`
(`+0x00`/`+0x10`/`+0x20`), `DllBase` (`+0x30`), `EntryPoint` (`+0x38`, 0 for
a module with none), `SizeOfImage` (`+0x40`), and `FullDllName`/
`BaseDllName` (`+0x48`/`+0x58`, counted UTF-16 strings built the same way as
the startup parameters). A module without a filesystem identity falls back
to the name Tequila already tracks rather than an empty string. An
already-published module keeps its entry's own address for the life of the
process; a newly-loaded one only extends the lists, and the whole loader
list is rebuilt fresh whenever the process's module set is replaced wholesale
(a fresh load, or the empty set once the process ends).

Tequila-specific policy and simplifications: Tequila does not track load
order, memory order and initialization order separately, so all three lists
are given the same order — the executable, then application DLLs, in
`modules`'s own order — where real Windows' three lists can differ. TQ81 moves publication of a dynamic batch before its attach callbacks, so
module lookup and PEB walks see all mapped members during initialization.
Windows' own system DLLs (`kernel32.dll` and the rest) are not real
modules to Tequila and have no loader-list entry, matching
`GetModuleFileName`'s existing behavior for their handles.

`app_ldr.c` asserts the layout (against a hand-written struct, and, where
the toolchain's header names a field, against `winternl.h` itself), walks
all three lists from a running MinGW program with a statically-imported DLL
and one loaded with `LoadLibraryA`, checks each is a well-formed, bounded
circular list, checks the three walks agree node for node, and cross-checks
every entry's `DllBase`/`SizeOfImage`/`EntryPoint`/`BaseDllName` against
`GetModuleHandle`.

Open / not implemented: `Flags`, `LoadCount`/`ObsoleteLoadCount`,
`TlsIndex`, `HashLinks`, `TimeDateStamp` and every other
`LDR_DATA_TABLE_ENTRY` field beyond those above; `PEB_LDR_DATA`'s
`SsHandle`, `EntryInProgress`, `ShutdownInProgress` and `ShutdownThreadId`.
Dynamic attach visibility is now implemented by TQ81 below.


## Dynamic module visibility during initialization (TQ81)

After mapping and binding a dynamic batch, Tequila publishes every member
before calling any `DllMain(DLL_PROCESS_ATTACH)`. `GetModuleHandle`,
`GetModuleFileName`, `GetProcAddress`, resources and PEB walks therefore
use the same module metadata during initialization as after it. Fault
ranges also cover the batch before guest initialization executes.

If initialization fails or requests process exit, already-initialized
members receive detach callbacks while the batch remains visible; only
then are its module records, loader-list links and fault ranges removed,
before the mapped images are released. Removal preserves surviving loader
entry addresses, including those of successful nested loads. This is
Tequila's rollback policy; it does not implement Windows loader locks or
reference counts. Microsoft documents the module handle passed to DllMain
and failure returning NULL from LoadLibrary in its
[DllMain contract](https://learn.microsoft.com/en-us/windows/win32/dlls/dllmain).
Exact PEB publication timing remains inferred, without a Windows oracle run.
Microsoft advises against LoadLibrary inside DllMain; the fixture's nested
loads stress Tequila's reentrancy and rollback policy, not a recommended
Windows application pattern or a claim of observed Windows behavior.

`app_visible` loads a DLL with a dependency, checks self/dependency lookup,
self filename and export lookup and PEB membership inside the callback,
then verifies success. A refused variant is loaded twice to check removal
and well-formed loader links, while a successful nested load survives both
failures. Existing unload and module-order limitations remain open; TQ83 below adds
dynamic TLS storage and callbacks.


## Forwarded exports in GetProcAddress (TQ82)

DOCUMENTED: PE forwarder strings identify another DLL's export by name or
ordinal (`DLL.name` or `DLL.#ordinal`), as specified by Microsoft's
[PE export address table contract](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format#export-address-table).
`GetProcAddress` now follows application forwarders using the same resolver
as dynamic import binding, across loaded application modules and registered
system behavior stubs. The result is the target's callable address, rather
than the forwarder string's address. Both source lookup by name and by
ordinal work, and successful lookup preserves last error.

Tequila policy: the existing 32-step resolution bound rejects loops and
excessively long chains. Missing modules, missing exports and unsupported
system ordinals return NULL with 127 (`ERROR_PROC_NOT_FOUND`), as do
invalid module handles. The loader already maps application dependencies
named by forwarder strings, so this lookup does not introduce another
module search or initialization path. Exact Windows failure behavior and
chain limits have not been verified by the Windows oracle.

`liblookup.def` and `app_lookup.c` check named and ordinal targets, source
ordinals, multi-hop chains, callable application and system targets,
address equality with direct lookup, last-error preservation, missing
modules/exports/ordinals, unsupported system ordinals, self and two-export
cycles, invalid handles and recovery after a failed lookup.


## TLS for dynamically loaded images (TQ83)

Dynamic batches now validate their TLS directories, assign indices beyond
active modules and populate every live thread's image-TLS array before any
initialization callback runs. Future threads also receive template copies.
Existing threads receive storage without a retroactive thread-attach
callback. Each module's process-attach callbacks run before its DllMain,
on the loading thread's current stack; a DLL without DllMain still receives
its TLS callbacks. Loading an already known module does not repeat setup.

Failed initialization runs detach callbacks for TLS modules reached by the
attach loop, then clears and frees this batch's per-thread copies and
removes its callback records before unmapping the images. Successful nested
loads keep their indices and storage. Thread-detach and process-detach
callback lists use current module records, so libraries loaded after thread
or process startup are included and failed batches are excluded.

Tequila limits/policies: image TLS uses stable arrays with capacity 1088,
independent of TlsAlloc's 1088 behavior slots. Indices follow active indices;
holes below surviving indices are not reused. Templates are limited to
16 MiB, index words and callback tables must fit inside the image, callback
addresses must lie in executable sections, and a terminator must occur
within 64 callback entries. Dynamic TLS validation or allocation failure
returns 193 (ERROR_BAD_EXE_FORMAT); this error mapping is Tequila policy.
Allocation, update, thread creation and cleanup share the TLS-record lock,
which is released before calling guest code. TQ84 adds a reentrant gate
for dynamic load/unload and thread TLS notifications. TQ85 adds DllMain
thread notifications and joined-thread shutdown; full startup loader-lock
semantics and alignment characteristics remain unimplemented. Exact callback ordering and
rollback policy have not been checked against a Windows oracle.
Microsoft's [DLL TLS example](https://learn.microsoft.com/en-us/windows/desktop/Dlls/using-thread-local-storage-in-a-dynamic-link-library)
discusses manual TlsAlloc storage and the lack of attach notifications for
preexisting threads; the PE-template implementation here extends TQ60.

`app_dyntls` starts with its own static TLS, creates a thread before loading
the DLL, rejects a non-executable callback, repeats a refused initialization,
then loads a valid DLL. It checks template data, zero fill, callback-before-
DllMain order, no repeated initialization, isolation on existing and new
threads, and detach notification counts. The CLI also zeros the valid DLL's
entry-point RVA and repeats the run to verify callback-only DLLs. A trace
assertion confirms exactly one surviving process-detach callback after the
entry point returns.


## Dynamic DLL lifetime and FreeLibrary (TQ84)

DOCUMENTED: each LoadLibrary call acquires a reference; FreeLibrary releases
one, unloading when a DLL is no longer retained. GetModuleHandle does not
acquire a reference. DllMain receives DLL_PROCESS_DETACH before unmapping,
with a NULL reserved argument for explicit unloading; its return value is
ignored. These contracts are described by Microsoft's
[FreeLibrary documentation](https://learn.microsoft.com/en-us/windows/win32/api/libloaderapi/nf-libloaderapi-freelibrary)
and [DllMain documentation](https://learn.microsoft.com/en-us/windows/win32/dlls/dllmain).

Tequila tracks direct load references and a graph of import/forwarder
module dependencies. Initializing modules are temporary roots; completed
modules are retained while reachable from a root. FreeLibrary selects
unreachable dynamic modules in reverse initialization order, including
cycles that no outside reference retains. LoadLibraryA/W and Ex variants
share this tracking. GetModuleHandle and GetProcAddress leave counts alone.
Module reference changes and logical unmapping emit MODULE.REFERENCE and
MODULE.UNLOAD events alongside existing detach and TLS callback events.

The selected batch stays mapped, published and TLS-accessible throughout
DllMain and TLS process-detach callbacks. Each module's DllMain is called
before its TLS detach callbacks. Then TLS blocks, metadata, loader-list
entries and their strings, fault ranges and lifetime records are removed,
and the owning mapped images are dropped. Survivors keep their loader-entry
addresses and TLS indices. A reentrant host-thread gate serializes dynamic
load/unload and TLS thread notifications; callbacks can perform nested
lookup without holding a Rust state mutex. A module selected for unloading
cannot be retained or freed recursively. Failed initialization removes its
lifetime records alongside the existing rollback.

Tequila policy/remaining limits: startup executable/DLL mappings and system
behavior handles remain pinned; FreeLibrary accepts their known handles
without unloading. A borrowed dependency handle with no direct references
cannot remove retention by its importers. Exact graph accounting, cycle
order, TLS detach ordering and last-error behavior have not been measured
against Windows. TQ85 adds thread and process-termination notifications. Full startup loader
locking and FreeLibraryAndExitThread remain open. Nested successful loads relying on a batch that subsequently
fails initialization are not qualified. This milestone covers explicit
FreeLibrary unloading, not those outstanding lifecycle behaviors.

`app_lifetime` verifies repeated A/W loads, dependency sharing, independent
references to a dependency, GetModuleHandle's lack of retention, callable
exports and intact TLS during ordered detach, ignored detach return values,
lookup removal, an unreadable former image header through lstrlenA, stale
handle rejection, fresh reloads, circular dependencies, forwarder target
retention, pinned startup/system modules, and independent references from
two guest threads. The trace asserts each expected dynamic unload occurs
once and in the expected order.


## DLL thread and process-termination notifications (TQ85)

DOCUMENTED: DLL_THREAD_ATTACH runs on newly created threads, and a clean
thread exit delivers DLL_THREAD_DETACH to currently loaded DLLs, including
those loaded after that thread began. Loading a DLL does not retroactively
attach existing threads. Process termination delivers DLL_PROCESS_DETACH
with non-NULL reserved after other threads stop, without delivering thread
detach to threads stopped by shutdown. Return values are ignored outside
process attach. Microsoft's
[DllMain contract](https://learn.microsoft.com/en-us/windows/win32/dlls/dllmain)
describes these notifications and reserved arguments.

Tequila records completed initialization order for both static and dynamic
DLLs. Thread attach visits initialized DLLs in that order, with each TLS
callback before DllMain. Clean thread return and ExitThread visit current
DLLs in reverse order, DllMain then TLS callbacks. The executable's TLS
callbacks precede DLL thread attach and follow DLL thread detach; it has
no DllMain. Dynamic process termination visits initialized dynamic DLLs in
reverse order, then the runner detaches startup DLLs in reverse order,
followed by executable TLS. Static callback-only DLLs are initialized and
notified even with zero entry-point RVA. Freed or failed dynamic batches
are absent from the initialized sequence and cannot be notified again.

Shutdown now joins other threads before final DLL/TLS notifications. A
thread-local scoped exception to import shutdown allows only the callback
thread to complete imports; other threads continue stopping at import
boundaries. DLL and TLS process-detach reserved arguments are non-NULL at
termination and remain NULL for explicit FreeLibrary. Normal thread
notifications hold the reentrant loader gate and do not hold state mutexes
across guest code. MODULE.THREAD_ATTACH/RETURN and
MODULE.THREAD_DETACH/RETURN describe DLL calls, while MODULE.TLS.CALL/RETURN
record TLS notifications; reserved values appear in lifecycle telemetry.

Tequila policies/limits: callback ordering has not been observed on Windows.
The startup runner performs final notifications on its main host/guest
thread, including when another guest thread initiated exit. If a guest
thread cannot stop, notifications are skipped and mappings retained so no
callback races abandoned code or a held loader gate. Startup-wide loader
locking, abrupt TerminateThread/TerminateProcess, DisableThreadLibraryCalls,
and FreeLibraryAndExitThread remain open. Recursive FreeLibrary during a
thread notification returns FALSE/6 to protect callback snapshots. Shutdown
callbacks cannot LoadLibrary (NULL/126), FreeLibrary (FALSE/6), or create a
thread (NULL/5); this prevents new loader/thread work during teardown. Waits
still use the already-shutdown dispatcher. These are explicit Tequila
policies, not claims of measured Windows failure behavior.

`app_notify` and four variants of `libnotify` check a startup dependency
chain, a dynamic DLL loaded after an existing thread starts, an explicitly
freed DLL, normal thread return, ExitThread, main-thread return, ExitProcess,
and shutdown of a blocked worker. The fixture checks TLS-before-DllMain
attach, intact per-thread storage through detach, ignored FALSE returns,
no retroactive attach, and guarded recursive unloading. The trace checks
module order, lack of forced-thread detach, non-NULL final reserved values,
completion of multiple imported calls in every final DLL and TLS callback,
and that every worker ends before final detach begins.

### TQ86 — Empty printer backend and common-dialog errors

`PRINTER.DIALOG` binds PrintDlgA/W; `DIALOG.ERROR` binds
CommDlgExtendedError. The documented Win64 PRINTDLG layout is 120 bytes.
PD_RETURNDEFAULT fails with PDERR_NODEFAULTPRN because Tequila has no
configured printer. Non-NULL hDevMode/hDevNames with PD_RETURNDEFAULT
fail with PDERR_RETDEFFAILURE. Other requests fail with PDERR_NODEVICES;
there is no printing dialog or printer backend. An incorrect lStructSize
returns CDERR_STRUCTSIZE. An unreadable pointer returns CDERR_INITIALIZATION
as an explicit Tequila policy. These calls leave caller memory and Win32
last-error unchanged. Common-dialog errors are kept per guest thread,
initialized to zero, and retained by the error getter.

Sources: Microsoft PrintDlgW, PRINTDLGW and CommDlgExtendedError documentation:
https://learn.microsoft.com/en-us/windows/win32/api/commdlg/nf-commdlg-printdlgw
https://learn.microsoft.com/en-us/windows/win32/api/commdlg/ns-commdlg-printdlgw
https://learn.microsoft.com/en-us/windows/win32/api/commdlg/nf-commdlg-commdlgextendederror

`entry_printing` checks A/W default queries, invalid structure size and
pointers, invalid default handles, unchanged fields and last-error,
nondefault requests, repeated error reads, and worker-thread isolation.
Wine WordPad 9.0 motivated this behavior: its first unresolved import was
PrintDlgW. After this change the isolated executable remains running until
an external 15-second timeout. This is not GUI qualification: its original
trace also shows failed main-window creation, and the CLI emits its flight
recorder only when execution returns. Diagnosing that failure and capturing
bounded runs remain the next application work.

### TQ87 — Extended menu resources and bounded application diagnosis

MENU.LOAD and class-default menu loading now recognize version-1 MENUEX
resources as well as classic version-0 MENU resources. The parser observes
the header offset, DWORD item alignment, UTF-16 labels, 32-bit command and
popup ids, popup help-id fields, nested trees and per-level end flags.
Separator/type flags, checked and disabled state survive materialization.
Header and popup help ids are consumed but help dispatch is not supported;
highlight/default state has no persistent representation in the current
menu model. Unknown resource versions/flags return 50; malformed headers,
truncated fields/strings, missing final items and depth beyond 64 return
1812. Parsing completes before any handles are allocated. These rejection
codes and the depth limit are Tequila policies.

Format sources:
https://learn.microsoft.com/en-us/windows/win32/menurc/menuex-template-header
https://learn.microsoft.com/en-us/windows/win32/menurc/menuex-template-item
Popup help-id placement is also described by the upstream Wine MENUEX
resource reader: https://github.com/wine-mirror/wine/blob/master/dlls/user32/menu.c

The MinGW/windres-built entry_menus resource checks nested popups, Unicode,
alignment, command/popup ids above 16 bits, type/state flags, separators,
and implicit class-menu loading during actual CreateWindowExW callbacks.
Parser tests check truncation, bad offsets/flags, unfinished popups and
excessive depth. WordPad's menu resource 0x898 begins with a version-1
header; previously this returned 50 before any creation message. It now
passes WM_NCCREATE and enters WM_CREATE, stopping at the unresolved
comctl32.dll!CreateStatusWindowW (RVA 0x8fb1). Main-window construction has
advanced but has not completed.

The CLI accepts --timeout-ms with a positive integer duration. A host
watchdog snapshots the bounded flight recorder when --trace is enabled
and exits the host process with 124 on expiry, without unmapping live
guest memory or attempting DLL/window teardown. Normal completion retains
its existing exit code and trace behavior. The deadline begins before
image mapping, after CLI file/display preparation. Timeout fixtures cover
a blocked Sleep and a guest spinning without imports; CLI tests also check
invalid values, normal early completion, and timeout without tracing.

### TQ88 — Native status bars and window-creation failure traces

CONTROL.STATUS.CREATE binds CreateStatusWindowA/W to the ordinary window
creation path, using the native msctls_statusbar32 class. Direct
CreateWindowExA/W creation of that class uses the same procedure and state.
Native state is discarded with the window by the existing control teardown.
The helper preserves caller style, text encoding, parent and 32-bit id;
NULL text is empty. Existing window errors and nested guest exits propagate.
The helper's instance comes from the main image, a Tequila policy.

Status bars keep independent parts and simple-mode text. SB_SETPARTS and
SB_GETPARTS use signed right edges, with -1 stretching to the client edge.
SB_GETRECT and SB_GETBORDERS expose geometry. SB_SETTEXTA/W,
SB_GETTEXTA/W and SB_GETTEXTLENGTHA/W use their explicit encoding and return
packed text lengths/drawing flags. WM_SETTEXT/GETTEXT/GETTEXTLENGTH address
part zero. NOBORDERS and POPOUT text flags work; unsupported owner-draw,
reading-direction and tab-parsing flags fail rather than reporting success.
Parts and text remain intact on invalid input. SB_SIMPLE switches to a
separate text slot (SB_SIMPLEID), SB_ISSIMPLE reports it, and changes send
SBN_SIMPLEMODECHANGE with a Win64 NMHDR to the parent without holding
control/window locks across the callback.

WM_CREATE and WM_SIZE align the bar to its parent's client bottom (or top
with CCS_TOP); CCS_NORESIZE preserves requested geometry. SB_SETMINHEIGHT
is applied by a subsequent WM_SIZE. Tequila uses its fixed bitmap font,
height max(minimum, GLYPH_HEIGHT+2)+4, and borders [0,2,2]. These metrics,
rejecting zero/excessive part counts, descending/negative edges other than
a final -1, unreadable/unwritable pointers, and minimum heights above 65535
are explicit policies. Native painting draws the face, part borders and
text clipped to each part’s width into the parent's surface. Font selection, size-grip
interaction, owner drawing, tab alignment, RTL, tooltips, icons, vertical
styles and other common-control positioning styles remain unsupported.

Sources:
https://learn.microsoft.com/en-us/windows/win32/api/commctrl/nf-commctrl-createstatuswindoww
https://learn.microsoft.com/en-us/windows/win32/controls/status-bars
https://learn.microsoft.com/en-us/windows/win32/controls/sb-settext
https://learn.microsoft.com/en-us/windows/win32/controls/sb-setparts
https://learn.microsoft.com/en-us/windows/win32/controls/sb-gettext

entry_statusbar checks A/W helpers and direct class creation, parent/id,
Unicode/ANSI text, packed flags, parts/rects, preserved state after failed
requests, simple-mode notification and text isolation, parent resizing,
minimum height, pixels, and destruction. CLI checks also verify that a
missing class records WINDOW.CREATE.FAILURE with the class, parent and
error code as a child of the original creation import. The existing
entry_window fixture checks procedure-refused creation telemetry. These
events distinguish a rejected creation from an unresolved import.

WordPad now creates its status bar at HWND 0x10014. Next it requests
ReBarWindow32, which fails with ERROR_CANNOT_FIND_WND_CLASS (1407) at caller
RVA 0x900f. It posts quit, refuses its main window's WM_CREATE, and exits
with zero. That is a failed application startup, not successful GUI
qualification. The rebar class and its toolbar children are the next
application-driven control work.

### TQ89 — Horizontal rebar containers

The native ReBarWindow32 class uses the standard creation, message routing,
painting and control-state lifetime machinery. RB_SETBARINFO/GETBARINFO
validate the 16-byte Win64 REBARINFO. No-image-list initialization works;
nonzero image-list assignment fails because there is no image-list backend.

RB_INSERTBANDA/W, RB_SETBANDINFOA/W and RB_GETBANDINFOA/W support style,
colors, text, child, minimum child size, band width/id, ideal size, LPARAM
and header width. The 128-byte Win64 structure and V3/V6 prefixes (76/108,
plus padded 80/112-byte variants) are read with size checks before field
access. Unsupported fields/flags, inaccessible memory, dimensions over
65535, invalid indexes, a child whose parent is not the rebar, and duplicate
child assignment fail before state changes. Child sizes and fixed-height
metrics are reported; variable-height bands are not supported. Image -1
and NULL background bitmap fields can be queried/set; nonempty images and
background bitmaps fail. There is a 256-band limit. These rejection rules
and limits are Tequila policies.

RB_DELETEBAND, RB_MOVEBAND, RB_SHOWBAND, RB_IDTOINDEX, RB_GETBANDCOUNT,
RB_GETRECT, RB_GETROWCOUNT/HEIGHT and RB_GETBARHEIGHT use the same band
state. Deleting a band does not destroy its child; children still parented
to the rebar follow ordinary subtree teardown when it is destroyed. Hidden
bands hide their child and occupy no row. WM_COMMAND, WM_NOTIFY, drawing
and list-item messages forward synchronously to the rebar's parent.

The horizontal layout wraps bands at the parent's client width; RBBS_BREAK
starts a new row. Each row uses the largest minimum child height (at least
Tequila's bitmap glyph height), with 4 pixels of padding and a 2-pixel row
and band gap. Header space uses text width, an 8-pixel gripper reservation
unless fixed/no-gripper, and padding; an explicit header width overrides
it. Minimum child width is retained even when a band exceeds the available
client width. Default/top alignment tracks the parent's client width;
CCS_BOTTOM aligns to its bottom, while CCS_NORESIZE preserves the control's
window geometry. WM_SIZE recomputes placement. These layout metrics are
inferred policy. Native painting draws backgrounds, text and gripper marks;
RB_SETBKCOLOR/GETBKCOLOR and RB_SETTEXTCOLOR/GETTEXTCOLOR maintain defaults,
with band colors overriding them.

Height changes send RBN_HEIGHTCHANGE with a Win64 NMHDR. No window/control
lock is held across a child procedure or parent callback. Nested layout
requests mark the layout dirty and are applied after the current pass.
A callback can alter band dimensions or destroy the rebar without recursive
layout or recreating destroyed state. Mouse dragging/reordering, vertical
bands, variable heights, image lists, background bitmaps, chevrons,
reparenting foreign children, tooltips, font selection and additional
rebar notifications remain open.

Sources:
https://learn.microsoft.com/en-us/windows/win32/controls/rebar-controls
https://learn.microsoft.com/en-us/windows/win32/api/commctrl/ns-commctrl-rebarbandinfow
https://learn.microsoft.com/en-us/windows/win32/controls/rb-setbarinfo
https://learn.microsoft.com/en-us/windows/win32/controls/rb-insertband
https://learn.microsoft.com/en-us/windows/win32/controls/rb-getbandinfo

entry_rebar independently checks Win64 offsets via MinGW static assertions,
empty/initialized bars, invalid image lists and pointers, A/W and old-prefix
band queries, 64-bit application data, child placement, row breaks, hiding,
moving/deleting bands, minimum dimensions, resizing, forwarded messages,
rendered pixels, reentrant band edits and destruction during notifications.
WordPad now creates the rebar and accepts its zero-image-list initialization,
then stops at comctl32.dll!CreateToolbarEx at caller RVA 0x90ab. Its toolbar
and full main-window construction remain unqualified.


### TQ90 — Horizontal toolbars with PE bitmap strips

ToolbarWindow32 is a native class using ordinary child-window lifetime,
painting and input routing. CreateToolbarEx creates toolbars from the
application's image strip resource, adds WS_CHILD, retains the control ID,
and initializes the Win64 32-byte TBBUTTON contract. DWORD and int arguments
are truncated to their declared width, including stack arguments whose
upper bits are unspecified. Resource strips are decoded as DIBs and divided
into fixed-size cells; each button's iBitmap chooses its image. Bad resource
IDs, dimensions, or image indexes fail before window creation. hBMInst must
name a mapped module; caller-supplied HBITMAP strips remain open.

TB_BUTTONSTRUCTSIZE is required before direct-class button insertion.
TB_ADDBUTTONSA/W, TB_INSERTBUTTONA/W, TB_DELETEBUTTON, TB_GETBUTTON,
TB_BUTTONCOUNT and TB_COMMANDTOINDEX maintain up to 256 buttons. Button
arrays are copied and validated before mutation; dwData and iString retain
all 64 bits. Direct ANSI/Unicode text pointers are copied for painting.
Only plain buttons, BTNS_SHOWTEXT and separators are accepted. String-table
indexes other than the empty zero/-1 values, image lists, dropdown/check/
group styles and string pools remain open. These limits are Tequila policies.

TB_GETITEMRECT/GETRECT, TB_SETBUTTONSIZE/GETBUTTONSIZE and TB_AUTOSIZE
share a single horizontal geometry model. Hidden buttons occupy no width;
separators use their specified width (at least 8). Default buttons are
24 by 22; source images are centered in each button, while text uses
Tequila's native metrics. Top/bottom alignment tracks parent width unless
CCS_NORESIZE is set. Wrapping and vertical layout remain open.

TB_ENABLEBUTTON/CHECKBUTTON/PRESSBUTTON/HIDEBUTTON, TB_SETSTATE/GETSTATE
and the five TB_ISBUTTON* predicates share stored state. An enabled,
visible plain button acquires capture on mouse down and sends WM_COMMAND
with its command ID and toolbar HWND on release over that same button.
Release elsewhere and capture loss cancel the click. No control or window
lock crosses a parent callback; the callback may destroy the toolbar.
Keyboard navigation, check-button toggling, tooltips and notifications
remain open.

Sources:
https://learn.microsoft.com/en-us/windows/win32/api/commctrl/nf-commctrl-createtoolbarex
https://learn.microsoft.com/en-us/windows/win32/controls/tb-addbuttons
https://learn.microsoft.com/en-us/windows/win32/controls/create-toolbars

entry_toolbar independently asserts Win64 structure offsets and checks
helper/direct creation, A/W insertion, 64-bit data, invalid requests without
state changes, geometry, hiding, disabled clicks, command delivery,
rendered pixels, parent-callback destruction and subtree cleanup.

### TQ91 — WordPad startup compatibility boundary

The application probe exposed several shared behaviors. ComboBoxEx32 is
registered as a native wrapper over Tequila's combo implementation; its
A/W item insertion maps text and item data to the ordinary combo list.
RichEdit20A/W classes use the existing plain edit behavior with EM_STREAMIN
and EM_STREAMOUT callbacks for text and basic RTF. RTF import discards
formatting; export writes a minimal RTF document. LoadLibrary recognizes
RICHED20.DLL as a built-in module name, though RichEdit is available before
that module is loaded. Other RichEdit exports and formatting remain absent.

StgCreateDocfile supports WordPad's null-name, in-memory request by returning
a guest IStorage interface. CreateStream/OpenStream and IStream Read, Write,
Seek, SetSize and Commit operate on named byte streams held in process memory;
data is lost when the process ends. QueryInterface returns E_NOINTERFACE,
several storage operations remain E_NOTIMPL, and there is no compound-file
serialization. EnumFontFamiliesExA/W call
the guest callback with five deterministic family records and native
structure layouts. GetDC(NULL) is approximated by a DC clipped to the first
top-level surface. qsort invokes the guest comparator over copied elements;
_wcsdup allocates a UTF-16 copy. RegisterWindowMessageA/W assigns stable
process-local IDs. DragAcceptFiles resolves the enablement request, but the
host has no file-drop event source.

`entry_storage` independently checks the COM vtables. It creates storage and
a named stream, writes and reads bytes, seeks, commits, closes, reopens the
stream and reads the same bytes. This verifies the in-memory stream ABI, but
not WordPad's complete open/save or file persistence path.

`entry_richedit_stream` drives EM_STREAMIN/EM_STREAMOUT via SendMessage,
checks basic RTF import into edit text and verifies RTF output. The callback
reader accepts MinGW's four-byte-packed EDITSTREAM layout and the naturally
aligned Win64 layout. Callback failures reach `dwError`; `SF_UNICODE` text
streams and partial output writes are handled. This remains plain text with
formatting discarded, not a complete RichEdit implementation.

The bounded WordPad probe now creates both bitmap-backed toolbars, both
ComboBoxEx controls, the RichEdit20W editor and the main window at HWND
0x10010. It enumerates fonts and enters the message loop, presenting frames
until the 1-second diagnostic timeout returns 124. The trace has no
unresolved imports, failed window creations, or guest exceptions before the
timeout. This establishes startup only. Stream callback behavior is
implemented and unit-tested, but WordPad has not yet exercised document
load/save. Menus, printing, dialogs, drag/drop, and visible interactive use
remain unqualified; several of those paths still reach unresolved imports.

GetOpenFileNameA/W and GetSaveFileNameA/W now resolve and report a valid
request as cancelled (FALSE with CommDlgExtendedError equal to zero); an
unreadable structure reports CDERR_INITIALIZATION. Tequila does not yet show
a picker or choose a path, so this keeps WordPad running after a cancelled
menu action but does not enable file selection. `entry_file_dialog_cancel`
checks the open/save cancel result and error state.

### TQ92 — WordPad command-line RTF load

The command-line file path exposed three more startup behaviors. UCRT
`isspace` supports WordPad's argument parsing; `SHGetFolderPathW` returns the
process current directory for `CSIDL_PERSONAL`; and `InsertMenuItemW` adds
extended menu items using the existing menu model. With a mapped `C:` drive
and an RTF filename argument, WordPad opens the file, reads it, streams 33
characters into RichEdit, builds its recent-file menu and reaches the message
loop. `ShellAboutW` returns success without showing its cosmetic dialog, so
it does not stop the run. The bounded run ends at the diagnostic timeout
(124), without an unresolved import, window-creation failure or guest
exception. The folder mapping is intentionally narrow, and the file picker
still cannot select a path.

### File-dialog continuation — host paths and Linux picker (2026-10-06)

The host-mediated selection introduced after TQ92 now uses host paths at
its interface. The runtime translates the initial directory through the
process namespace and converts selected paths back to mapped drive letters.
The most specific mapped root wins. Selections outside mapped drives or
with unrepresentable Windows names report FNERR_INVALIDFILENAME; they do
not create new drive mappings. The Linux backend uses an embedded GTK3 picker,
with a Zenity fallback, for single-file Open and Save As dialogs when explicitly
enabled (`tequila run --display linux`). Cancellation, missing picker support,
and headless sessions return FALSE with no common-dialog error. Save requests
ask the picker to confirm overwrite.

The selection fixture checks ANSI and Unicode open/save paths and offsets.
A short output buffer reports FNERR_BUFFERTOOSMALL and, where two bytes are
available, stores the required character count in its first WORD, following
[Microsoft's documented contract](https://learn.microsoft.com/en-us/windows/win32/dlgbox/open-and-save-as-dialog-boxes).
Namespace tests cover overlapping roots, Unicode filenames, outside paths,
parent traversal and invalid/reserved Windows names. `cargo test --workspace`
passes outside the sandbox (guest-memory syscalls are denied inside it).
A fresh 1000-ms headless WordPad startup probe ends at diagnostic code 124,
in its message loop, with no unresolved imports, window creation failures,
or guest exceptions in the bounded trace.

This qualifies the selection adapter and preserves startup. The native
picker UI and WordPad's complete interactive edit/save/reload workflow have
not been qualified. Default extensions are implemented separately from the
selected filter. Hooks, multiple selections, and the remaining OPENFILENAME
flags are not implemented. RichEdit still discards imported formatting;
structured storage remains in memory.

### WordPad window-close continuation

A Linux window-manager close request after mapped command-line RTF loading
previously reached the unresolved `user32.dll!GetWindowPlacement` import.
`WINDOW.PLACE` now returns the 44-byte guest `WINDOWPLACEMENT` with the
current normal window rectangle. It validates the handle, structure length,
and guest memory. Minimize/maximize placement is not modeled, so `showCmd`
reports `SW_SHOWNORMAL`. A new freestanding guest fixture checks geometry
before and after a move and failure for invalid length and handle. A bounded
Linux WordPad close probe reached this import and then exited 0, without
unresolved imports, failed window creations, or guest exceptions. This does
not establish interactive open/edit/save/reload or preservation of formatting.

### WordPad headless open/edit/save/reload probe

An opt-in test using the installed Wine 9.0 AMD64 WordPad binary (not vendored)
uses the headless display's input events and a scripted `HostFiles::pick_file`
implementation. A cancelled Open leaves the document window, a subsequent
selected Open loads mapped basic RTF, keyboard editing and Save produce changed
RTF bytes on the host filesystem, and a fresh runtime process reads that file
and streams it into RichEdit (`EM_STREAMIN`). Both guest runs handle a
headless close request and exit normally with code 0. An opt-in headless-frame
capture was visually inspected: the reloaded editor displays `Sample text zq`.
This does not qualify the Zenity picker UI or rich formatting preservation.

### Native WordPad basic-RTF session under isolated Xvfb

The real Zenity picker was exercised on an isolated Xvfb display, without
moving desktop focus. A mapped RTF file was selected through its location
field, edited in WordPad, saved to its host path and opened in a fresh guest
process. Host bytes contain the inserted `xyzmarker`; captured first and
second process frames visibly show `Fresh text  xyzmarker`. Both processes
exited 0 after close requests. Another process cancelled native Open with
Escape, retained its window and exited 0. Bounded traces from these runs have
no unresolved imports, failed window creations or guest exceptions. The
existing-file basic RTF path is qualified; that probe alone did not establish
Save As, filters, extension behavior, or formatting preservation.

### WordPad Save As and default extension

The actual Wine WordPad `GetSaveFileNameW` request used flags `0x800806`,
filter index 1, and `lpstrDefExt = "rtf"`. For a selected new mapped path
without a suffix, the dialog now appends `.rtf` before writing the ANSI or
UTF-16 output path and its `nFileOffset`/`nFileExtension`. A freestanding
guest checks both encodings and `CommDlgExtendedError`. On private Xvfb, real
Zenity Save As created basic RTF containing `Second saveas` under the
extension-added name; the saving process closed with code 0, and a fresh
WordPad process visibly displayed that text and closed with code 0. Native
Save As cancellation also exited normally without creating a new file.
The native overwrite attempt remained in GTK filename completion until its
deadline and did not alter the existing RTF; overwrite behavior (especially
when the suffix is appended after Zenity), filters, and formatting preservation
remain unqualified.

### Save As overwrite safety and OFN_EXTENSIONDIFFERENT

When a Save dialog carries `OFN_OVERWRITEPROMPT` (`0x2`), the picker
(`--confirm-overwrite` in Zenity) only checks the literal name chosen in the
GTK widget. A no-suffix selection can map to an already-existing `.rtf` after
Tequila appends `lpstrDefExt`, which the picker never saw. The adapter now
resolves the final guest destination, and if it maps to an existing host file
that differs from the picker's own returned path, it requires a second host
confirmation (`HostFiles::confirm_overwrite`, a `--question` Zenity prompt on
interactive Linux; a non-interactive backend refuses) before returning success.
Declining leaves the original bytes untouched and the call fails with no
common-dialog error, matching a user who cancels the replace prompt.

Independently, when the user supplies an explicit extension that differs from
`lpstrDefExt` (case-insensitive), the dialog sets `OFN_EXTENSIONDIFFERENT`
(`0x400`) in `Flags`; a matching extension clears it. Three freestanding guest
fixtures cover this: the no-suffix collision (confirmation requested, original
bytes preserved on decline then replaced on accept), an explicit differing
extension (preserved verbatim, flag set, no picker re-prompt), and the existing
extension-append path. Qualified by portable runtime tests only; interactive
overwrite against real WordPad on a live picker remains unproven.

### RichEdit RTF retention across an unedited round trip

The RichEdit control models its content as plain text, so a document loaded by
`EM_STREAMIN` with `SF_RTF` previously lost all formatting: on `EM_STREAMOUT`
the control reserialized a minimal `{\rtf1\ansi ...}` document from plain text,
destroying bold/font/color on a plain open-then-save. The control now retains
the exact bytes of a freshly streamed-in RTF document (`ControlState::
retained_rtf`) and streams them back verbatim on an unmodified `SF_RTF`
`EM_STREAMOUT`, so an open/save round trip with no edits preserves formatting
this model cannot otherwise represent. Any content mutation (`edit_replace`,
reached by typing, `EM_REPLACESEL`, deletion) and a `WM_SETTEXT` drop the
retained document; output then falls back to reserialized minimal RTF.
Non-RTF stream-in (`SF_TEXT`/`SF_UNICODE`) and a stream that ended in error
retain nothing. `entry_richedit_roundtrip` streams in a bold document, confirms
the unedited save is byte-identical (still carries `\b` and a `fonttbl`), then
edits and confirms the next save reserialized without them. This is faithful
byte retention for the unmodified case, not a character-formatting model: it
does not track per-run formatting, so edits still collapse the whole document to
plain RTF, and it was not compared against real WordPad's own reserialized
output (which would differ byte-for-byte while preserving the same formatting).

### RichEdit per-character formatting (EM_SET/GETCHARFORMAT)

The RichEdit control now carries a per-character formatting run vector
(`ControlState::char_fmt`, one `CharFmt` per text character) kept aligned with
the text by `edit_replace`: inserted characters take an empty-selection
`EM_SETCHARFORMAT` format (`pending_fmt`) or inherit the character to their
left. `EM_SETCHARFORMAT` reads the leading `CHARFORMAT`/`CHARFORMAT2` fields
(dwMask, dwEffects, yHeight in twips, crTextColor) common to every variant and
applies bold/italic/underline/strikeout, size (twips/10 → RTF half-points) and
color (`CFE_AUTOCOLOR` clears it) to the selection, or to the whole control
without `SCF_SELECTION`; an empty selection sets only the insertion format.
`EM_GETCHARFORMAT` reports the attributes uniform across the selection: a
`CFM_*` mask bit is set only when every character in the range agrees, with the
matching `CFE_*` effect, yHeight and color written back within the structure's
own cbSize, and returns the mask. On `EM_STREAMOUT` with `SF_RTF`, text with any
non-default run is serialized with a `\colortbl` and `\b`/`\i`/`\ul`/`\strike`,
`\fsN`, `\cfN` toggles emitted only where a run changes; all-default text still
produces the minimal `{\rtf1\ansi ...}` document, and a loaded-but-unedited
document still streams back verbatim (retention takes precedence).

`entry_richedit_format` types `Hello world`, makes `Hello` bold+red and `world`
italic, confirms `EM_GETCHARFORMAT` reports italic-not-bold on the italic run
and no uniform bold/italic across the whole span, and that the streamed RTF
carries `\b\cf1`, `\i`, a `\colortbl` and `\red255\green0\blue0`. It ran red
before implementation and passes now. This models character runs, not
paragraph formatting, fonts/faces (`\fN`/`fonttbl`), tabs or `CHARFORMAT2`
extensions; `EM_SETCHARFORMAT` with `SCF_WORD` is treated as a plain selection
set, and nothing here was compared against a real Windows RichEdit's own RTF.

### RichEdit font faces (CHARFORMAT szFaceName and the RTF font table)

`CharFmt` gained an interned font index (`face: Option<u16>`) into a per-control
font table (`ControlState::fonts`), keeping `CharFmt` `Copy`. `EM_SETCHARFORMAT`
with `CFM_FACE` reads `CHARFORMATW::szFaceName` (UTF-16 at offset 26, up to 32
units), interns the name into `fonts` (deduplicated, never shrinks) and records
its index on the affected run. `EM_GETCHARFORMAT` reports `CFM_FACE` when the
range shares one face and writes the name back into `szFaceName` within the
caller's `cbSize`. `EM_STREAMOUT`/`SF_RTF` now emits a `{\fonttbl{\fN\fnil
name;}...}` table ahead of the color table and a `\fN` control word wherever a
run's face changes.

`entry_richedit_font` types `Hi`, sets the whole control to `Courier New`,
confirms `EM_GETCHARFORMAT` returns `CFM_FACE` with `szFaceName` `Courier New`,
and that the RTF carries a `\fonttbl`, the face name and `\f0`. It ran red
before implementation and passes now. Only the face name is modeled — not pitch
or charset (`\fnil` is emitted for every font), and faces are not matched
against real installed fonts; nothing was compared against a real RichEdit.

### Common-file dialog filter lists and selected type

`GetOpenFileNameA/W` and `GetSaveFileNameA/W` decode `lpstrFilter` as
NUL-terminated display-name/pattern pairs, split semicolon-separated patterns,
and pass them in order to `HostFiles::pick_file`. Reads are bounded to 32768
TCHARs; unreadable, unterminated or incomplete lists return false with
`CDERR_INITIALIZATION` (Tequila's inferred invalid-input policy). With a
nonempty list, zero or out-of-range `nFilterIndex` defaults to one. A successful
host selection returns a one-based filter index, written to `nFilterIndex` on
success. With no filters the host uses index zero. Cancellation leaves the
index unchanged. `lpstrDefExt` remains the suffix source independently of type.

When `lpstrCustomFilter` points to a bounded pair of strings, the runtime adds
that custom name and pattern to the host filter list before the `lpstrFilter`
entries. `nFilterIndex == 0` selects the custom filter; when the host returns
it, the guest index remains zero. Selecting a standard filter returns its
original one-based index. On success, the current selection's patterns are
copied into the custom buffer's second string, truncated to the smaller of the
declared capacity and 32768 TCHARs, then NUL-terminated. This models the
persistent custom pattern, not patterns typed interactively into the picker.

The layout, paired strings, semicolon patterns and one-based indices follow
[Microsoft's OPENFILENAME documentation](https://learn.microsoft.com/en-us/windows/win32/api/commdlg/ns-commdlg-openfilenamea).
The host abstraction uses named pattern lists rather than Windows structures.
On Linux, the embedded GTK3 chooser helper displays all filters in one picker,
uses a case-insensitive Windows-style `*`/`?` matcher, and returns the active
filter index. GTK save dialogs request native overwrite confirmation. If
Python GTK3 introspection is unavailable, the backend falls back to Zenity,
which uses a separate type-selection step and the active type's file filter.
The fallback maps `*.*` to `*`, expands ASCII letters into case variants,
broadens non-ASCII letters to `*`, and broadens very long patterns with `?` to
avoid hiding mixed-case names. These are local backend semantics; exact
Windows wildcard behavior, non-ASCII case folding, and native overwrite
interaction remain unverified against Windows. See [Microsoft's filter
rules](https://learn.microsoft.com/en-us/windows/win32/dlgbox/open-and-save-as-dialog-boxes).

For A entry points, input and output strings use the Windows-1252 mapping,
including punctuation in byte range 0x80–0x9F. Other active ANSI code pages
are unsupported. The selected leaf name is copied to `lpstrFileTitle` when its
optional buffer is large enough; a too-small title buffer is left untouched.
The title-buffer edge behavior and character mapping have not been checked
against a Windows oracle.

`entry_file_dialog_filters` exercises ANSI and UTF-16 lists, multiple patterns,
initial type two, zero/out-of-range fallback, a different host-selected type,
and suffix independence for Save As; it also exercises Open. The test host
checks the decoded request and the guest checks index/path writeback. A unit
test rejects incomplete and page-boundary unterminated lists. These are local
regressions, not Windows-oracle comparisons.

`entry_file_dialog_custom` exercises UTF-16 custom-filter input, index zero,
selection of a regular filter, writeback to the custom pattern buffer, then
selection of the custom filter again with index zero preserved.

### RichEdit paragraph format model

`EM_SETPARAFORMAT` and `EM_GETPARAFORMAT` accept the 156-byte PARAFORMAT
and 188-byte PARAFORMAT2 layouts. The common subset models left/right/center
alignment, first-line and right indents, subsequent-line offset, relative
start-indent changes, and up to 32 plain left tab stops (twips). Set applies
to every paragraph touched by the selection, including an empty caret's
paragraph; an exclusive end at the next paragraph's start leaves it alone.
Get returns the first paragraph's properties and masks out mixed attributes.
An empty final paragraph has independent properties. Inserted paragraph breaks
inherit the source paragraph; joins retain the first paragraph's properties.
WM_SETTEXT and stream-in reset the model. Formatting drops retained source RTF.

RTF serialization emits paragraph resets, `\ql`/`\qr`/`\qc`, `\li`, `\ri`,
`\fi` and `\tx`, alongside existing character runs. Since dxStartIndent is
the first-line position and dxOffset is subsequent lines relative to it,
RTF left indent is their sum and first-line indent is negative dxOffset.

Structure and mask semantics follow Microsoft's
[PARAFORMAT](https://learn.microsoft.com/en-us/windows/win32/api/richedit/ns-richedit-paraformat)
and [EM_GETPARAFORMAT](https://learn.microsoft.com/en-us/windows/win32/controls/em-getparaformat)
documentation. This is documentation-derived behavior, not Windows-observed.
Invalid sizes/counts, unsupported set masks and encoded non-left tab stops
return zero without mutation (an inferred failure policy). PARAFORMAT2 extra
fields, numbering and paragraph rendering remain unsupported. Imported RTF is still retained
verbatim only until an edit; it does not populate paragraph or character models.

`entry_richedit_paragraph` covers both layouts, selection boundaries, mixed
masks, partial updates, split/join inheritance, relative indentation, final
empty paragraphs, RTF controls, invalid structures/counts and text reset.

### RichEdit selection offsets

`EM_SETSEL` and `EM_GETSEL` accept and report UTF-16 code-unit offsets;
`EM_EXSETSEL` and `EM_EXGETSEL` use the same offsets in `CHARRANGE`. The shared
edit model stores Unicode scalar indexes, so offsets inside a surrogate pair
clamp to the scalar's preceding boundary. `EM_GETSEL` writes full 32-bit
positions through its optional pointers and returns `-1` if either position
exceeds 65535. These semantics follow Microsoft's
[EM_GETSEL](https://learn.microsoft.com/en-us/windows/win32/controls/em-getsel),
[EM_SETSEL](https://learn.microsoft.com/en-us/windows/win32/controls/em-setsel),
[EM_EXGETSEL](https://learn.microsoft.com/en-us/windows/win32/controls/em-exgetsel),
and [EM_EXSETSEL](https://learn.microsoft.com/en-us/windows/win32/controls/em-exsetsel)
documentation; they have not been checked against Windows.

### RichEdit scoped formatting import

RTF stream-in populates the common character/paragraph models, with scoped
format restoration, font/color table lookup, Unicode fallback skipping and
surrogate-pair decoding. Ignorable and known non-body destinations are skipped
through nested groups; binary payload lengths prevent braces in data from
changing parser state. Supported formatting survives subsequent text edits and
RTF serialization. Exact source retention still applies before editing.

Regression evidence: the independent `entry_richedit_roundtrip` guest queries
imported bold/font properties and checks retained formatting after replacement;
parser tests cover nested effects, sparse font IDs, colors, paragraph indents,
tabs, skipped destinations, Unicode and edited serialization. This is local
implementation evidence, not Windows-oracle qualification. ANSI bytes retain
the runtime's Latin-1 subset; code pages, styles, lists, tables, objects and
extended format controls are not modeled. Unknown properties are ignored;
unsupported formatting may be lost after editing.


### RichEdit CP1252 import and WordPad formatting qualification

RTF raw bytes and hex escapes now use CP1252 by default and honor scoped
`\ansi` / `\ansicpg1252` declarations. Smart punctuation, euro and accented
font names decode alongside `\uN` text and skipped fallback bytes. Explicit
Latin-1 (`\ansicpg28591`) retains its byte mapping. Other code pages still use
the legacy byte mapping; font-specific charset/code-page overrides, multibyte
encodings and arbitrary RTF fidelity remain unsupported.

The independent round-trip guest now queries imported alignment, first-line
and right indents, offset and tabs, checks mixed CP1252/Unicode text, edits,
streams out and reopens those saved bytes in a fresh control. It verifies text,
bold and paragraph properties after reopening, exact source retention before
editing, and dirty-state handling for unchanged format requests.

The installed Wine 9.0 AMD64 WordPad executable passed the opt-in headless
cancel/open/edit/save/fresh-process-reopen/close session with bold, centered
indented text, a tab stop, smart quotes, Greek alpha and euro. Saved host bytes
retain those supported controls and Unicode characters. This probe uses
scripted host selection, not a native Zenity picker or a Windows oracle.

That session exposed a general default-format bug: WordPad's post-save
`EM_SETCHARFORMAT` with wParam zero reformatted all existing text and marked
it dirty again. Default formats now have separate state, are returned by
`EM_GETCHARFORMAT` without SCF_SELECTION, and supply formatting when inserting
into an empty control. SCF_ALL still applies to existing text. Updating the
default leaves existing runs and retained RTF intact; unchanged supported
character/paragraph requests also preserve retention and dirty state.
Default font references survive imported font-table replacement.
The distinction between default, selection and all-text formatting follows
[Microsoft's EM_SETCHARFORMAT documentation](https://learn.microsoft.com/en-us/windows/win32/controls/em-setcharformat).
Other flags such as SCF_WORD and extended format properties remain outside
this model. Native isolated WordPad/Zenity and Windows-observed RichEdit
qualification remain outstanding.
