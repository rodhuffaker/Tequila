# Next step: a real USER32.dll window/message surface bound, reusing
# tequila-window (the same pure model tequila-runtime's own real
# 64-bit-ABI window adapter already builds on) as a new dependency -
# CreateWindowExW's real WM_NCCREATE/WM_CREATE sequence,
# DispatchMessageW/CallWindowProcW's real guest-callback dispatch, and
# a CreateProcessW probe that found the real installer crashes before
# ever reaching window creation at all

## CreateProcessW probe: blocked on the GUI surface, not itself

Asked to scope `CreateProcessW` (one of the two items the prior entry
named as still needing a real decision, not a grind). A throwaway
probe - stubbing `CreateProcessW` itself plus every already-bound
cluster - never even reached it: `bind_imports`'s own eager,
whole-table resolution means the *entire* `user32.dll` surface (and
the delay-imported `GetLogicalProcessorInformation`/
`GetNativeSystemInfo` pair) has to resolve first, before the real
installer's guest code runs at all. Stubbing those too (dummy
closures, not real behavior), the installer's imports fully resolved
and it started running real code - but it crashed
(`AccessViolation` at `eip=0`, a call through a null pointer) *before
`CreateWindowExW` was ever called*, confirmed by instrumenting that
stub directly. So for this real installer, `CreateProcessW`'s own
call site sits behind whatever early GUI/resource initialization
happens first: the two "remaining items" are causally ordered, not
just topically related.

## Found: a complete, already-proven Win32 window/message-queue adapter already exists - for a different ABI

Before treating the `user32.dll` surface as "from scratch" work,
looked for prior art: `crates/tequila-runtime/src/behaviors/window.rs`
(2973 lines) is a complete, real, already-proven Win32 window/message
adapter, built on `crates/tequila-window` - a pure,
host/display-independent model (window classes, the window tree,
per-thread message queues; zero display/paint/input logic of its own)
that depends on nothing but `tequila-gdi` (a plain `Rect` type). Its
own crate doc says explicitly that byte layouts and guest-callback
calling are "the adapter's job" - i.e., it was designed from the start
to support more than one ABI adapter reusing the same model. None of
`tequila-loader32`'s own 12 real gap functions touch painting (no
`BeginPaint`/`InvalidateRect`), so a real display backend was never
needed for this slice.

## Bound a real USER32.dll surface: `tequila-loader32`'s first new dependency

Took `tequila-window` as `tequila-loader32`'s first dependency beyond
`tequila-pe`/`tequila-abi32`/`libc` - a small one (just `tequila-gdi`
transitively), and consistent with `tequila-window`'s own stated
design intent, not the larger `tequila-runtime`/`tequila-host`
commitment its own prior "zero dependency... by design" phrasing might
have suggested. New `Imports::bind_standard_windows` binds
`RegisterClassExW`, `CreateWindowExW`, `DestroyWindow`,
`TranslateMessage`, `PeekMessageW`, `DispatchMessageW`,
`CallWindowProcW`, `GetSystemMetrics`, `SetWindowLongW`,
`MessageBoxW`/`MessageBoxA`, `MsgWaitForMultipleObjects`,
`LoadStringW`, `ExitWindowsEx`, `PostQuitMessage` - the real 12-function
gap, plus `RegisterClassExW`/`PostQuitMessage` (not themselves in that
gap, but the necessary companions any real `CreateWindowExW` caller
needs, and the only way a fixture here can exercise real guest-callback
dispatch at all).

`CreateWindowExW` sends real `WM_NCCREATE` then `WM_CREATE` to the new
window's own procedure before returning, exactly as real Windows does
(confirmed against `tequila-runtime`'s own adapter) - a two-step
`GateOutcome::Jump`/`Continuation` walk, the same structure
`raise_step`/`unwind_step` already establish. Unlike those two
precedents (and `EnumCalendarInfoW`'s), this walk's own state - and
`DispatchMessageW`/`CallWindowProcW`/`DestroyWindow`'s - is kept on a
real stack (`Vec`), not a single shared slot: a window procedure
calling any of these itself (a child window, `DefWindowProc`/
subclassing chains, nested message loops) is the expected case for
real Win32 code, not a rare one the way recursing into
`RaiseException`/`RtlUnwind`/`EnumCalendarInfoW`'s own callback is.

Found and fixed a real bug along the way, not in the new binding logic
but in `Imports::new()` itself: `#[derive(Default)]` gives `windows`
(an `Arc<Mutex<WindowSystem>>`) `WindowSystem::default()`, which
leaves `next_atom` zeroed - real Windows's own first class atom is
never `0`, so every single `RegisterClassExW` call failed
(`TooManyClasses`) immediately, on the very first real class, until
`Imports::new()` was fixed to explicitly reset it to
`WindowSystem::new()`'s own real starting values after construction.

Honest, named gaps: no class is ever pre-registered (a real system
class - the dialog class, `"BUTTON"` - a guest never itself registers
is simply `ClassNotFound`, the same real outcome actual Windows gives
an unregistered name); `TranslateMessage` always `FALSE` (no real
keyboard input source exists); `WM_PAINT` is never delivered (no real
display exists yet, the same gap `tequila_window`'s own crate doc
already names); `GetSystemMetrics` only answers `SM_CXSCREEN`/
`SM_CYSCREEN`; `LoadStringW` always fails (no real `RT_STRING`
resource-block parser exists yet); `MsgWaitForMultipleObjects` never
genuinely blocks on a handle; `DestroyWindow` sends `WM_DESTROY`, not
also the real `WM_NCDESTROY`. Fixture: `entry_windows32.c`, using real
`<windows.h>` structs throughout (not hand-rolled byte layouts), so a
real layout mismatch in the binding itself is what a failure would
mean.

## What's left

`CreateProcessW` itself is still unbound - this session's own real
finding is that binding it alone would not be independently testable
against the real installer without also chasing down whatever crashes
before `CreateWindowExW` (unrelated to this new surface's own
correctness, not yet diagnosed). The `user32.dll` surface this session
bound is deliberately narrower than everything real Win32 GUI code
might need (no painting, no real input, no resource-string loading) -
real, named gaps above, not a claim of completeness.

# Next step: the remaining 3 of "do the 5 remaining items" bound -
# VerSetConditionMask/VerifyVersionInfoW (after fixing a real Gate
# EDX/ESP architecture bug that was blocking them honestly),
# EnumCalendarInfoW (this loader's first real guest-callback call),
# and RaiseException (its own real fs:[0] search-pass walk) - leaving
# only CreateProcessW and the user32.dll GUI surface, both real
# architectural decisions, not bindings to grind out

## Fixed a real Gate architecture bug before binding VerSetConditionMask/VerifyVersionInfoW

The prior entry below named the real blocker precisely:
`VerSetConditionMask` genuinely returns a 64-bit `ULONGLONG` in
`EDX:EAX`, but `tequila_abi32::trampoline::resume32_addr()`'s own
resume stub used EDX as an internal transport register for the
resumed guest's new ESP - meaning every single gate call already left
a real nonzero address in EDX on resume, invisible for ordinary
u32-returning stdcall functions (EDX is fully volatile there) but a
real, wrong answer for this one genuinely 64-bit-returning case.

Fixed by routing ESP through a dedicated memory scratch slot instead
(`trampoline::esp_scratch_addr()`), freeing EDX for a new
`GateOutcome::ReturnWide { eax, edx }` variant - extending
`tequila_gate_dispatch`'s own contract to a 6th out-pointer (passed via
R9, SysV's own 6th integer argument register) and growing
`tequila_gate_glue`'s own stack frame by one 16-byte unit (`sub/add
rsp, 48`, not 32) to carry it, the same alignment discipline this
file's own earlier entries already establish for this exact area.

The first version of this fix used a single process-wide `OnceLock`
for the scratch slot and stub page, which reintroduced a *third* real
register-preservation-adjacent bug in this same area: ~30% intermittent
failures in `tequila-abi32`'s own real-concurrent-host-threads tests,
confirmed via 20+ repeated runs and a `git stash` A/B (0/8 failures on
the pre-fix baseline) - two host threads racing to resume through the
*same* shared ESP slot. Fixed by making both the scratch slot and the
stub page thread-local, built lazily per host thread, mirroring the
pre-existing `singleton_stub()` pattern `exit32_addr`/`resume_slot_addr`
already use. Confirmed fixed with 30 consecutive release-mode and 15
consecutive debug-mode runs, 0 failures either way.

With that fixed, bound both `VerSetConditionMask` (Wine's own real
3-bit-per-flag packing algorithm, `dlls/ntdll/unix/version.c`) and
`VerifyVersionInfoW` (Wine's own real per-field comparison cascade and
its real short-circuit rule, `dlls/kernel32/version.c`), evaluated
against this loader's own already-committed `GetVersionExW` values.
Fixtures: `entry_verconditionmask32.c`, `entry_verifyversioninfo32.c`.

## EnumCalendarInfoW: this loader's first real guest-callback call

Every earlier entry in this file noted the same real gap whenever a
bound function's own real contract needed it: nothing in
`tequila-loader32` had ever called *back* into 32-bit guest code from a
native Gate handler before - only ever the other way around. Built it
using the established `GateOutcome::Jump`/`Continuation` idiom (first
built for `RtlUnwind`): the handler validates locale/calendar, looks up
the requested `CALTYPE`, writes the real string into a fresh guest
page, builds a fake call frame below the guest's own stack pointer, and
`Jump`s directly into the guest's own callback function pointer: a
shared `Continuation` receives its real return value but always
resumes the *original* call with `EAX = 1`, matching real
`EnumCalendarInfoW`'s own "TRUE regardless of the callback's own
per-entry answer" contract.

Caught a real bug, but in the fixture, not the binding: it passed
literal `0` for `Locale` in every call, which this binding correctly
rejects (only `LOCALE_USER_DEFAULT`/`LOCALE_SYSTEM_DEFAULT`/
`LCID_EN_US` are real, honest, supported locales) - diagnosed by
re-reading the binding's own validation, not by doubting it. Fixture:
`entry_enumcalendarinfo32.c`.

## RaiseException: a real fs:[0] search-pass walk, reusing RtlUnwind's own established idiom

Earlier sessions deferred this as needing full register capture at an
arbitrary call site - a real gap that still exists - but closer reading
of real SEH semantics found the walk itself does not actually need it.
Real compiler-generated handlers (`_except_handler3`/`4`) that decide to
*handle* an exception never return a disposition for that case at all:
they call `RtlUnwind` themselves (already bound) and jump directly to
their own `__except` block, so this binding's own walk - exactly like
`dispatch_seh`'s own hardware-fault loop - only ever actually observes
`EXCEPTION_CONTINUE_SEARCH` in practice. Built as another
`GateOutcome::Jump`/`Continuation` walk (`raise_step`, mirroring
`unwind_step`'s own structure), with a real `EXCEPTION_RECORD`/`CONTEXT`
built from the call's own real arguments (code, flags, and up to 15
real `ExceptionInformation` entries) - general-purpose registers left
genuinely `0`, a named gap (nothing preserves them for an ordinary call;
see the method's own doc for why this is narrow in practice, not
common: "continuing" a software-raised exception would just re-raise
the same code).

`EXCEPTION_CONTINUE_EXECUTION` is a deliberate, named exception to that
reuse: unlike `dispatch_seh`'s own top-level hardware-fault path (which
*can* honor it, via a completely separate full-context resume
mechanism), this binding treats it identically to "unhandled" - there
is no real captured register state to resume *with* in the first
place, and `GateOutcome` itself has no variant for an arbitrary-register
resume. An unhandled/end-of-chain exception matches real Windows's own
default top-level behavior as closely as `GateOutcome`'s own vocabulary
allows: every other thread is stopped (`terminate_other_threads`) before
`GateOutcome::Exit(code)` ends this one, the real exception code itself
becoming the exit value - the same real, observable convention an
actual crashed Windows process's own exit code often carries.

Found one real bug while building this, in the call-frame layout
itself (not the concept): `ContextRecord` was written to the
`EstablisherFrame` slot (`call_esp + 8`) instead of its own
(`call_esp + 12`), with `EstablisherFrame` itself never written at all
for the first call - caught immediately by the fixture's own
deliberate-fault-on-wrong-data design (the access violation's own fault
address, not a `0xDEADxxxx` sentinel, confirmed a genuinely wrong
`EXCEPTION_RECORD`, not a believable-looking wrong answer). Fixture:
`entry_raiseexception32.c`.

## What's left of "do the 5 remaining items"

Of the 5: `VerSetConditionMask`+`VerifyVersionInfoW` (together, via the
Gate fix), `EnumCalendarInfoW`, and now `RaiseException` are done - 3
of 5, or counting the pair separately, 4 of 6 individual imports.
Genuinely remaining:

- **`CreateProcessW`** - a real product/architecture decision, not a
  binding to grind out: spawn a real host process, recursively nest
  another loader invocation, or something else entirely. Not yet
  analyzed in depth this session.
- **`user32.dll`'s 12-function GUI surface** (`CreateWindowExW`,
  `TranslateMessage`, `CallWindowProcW`, `PeekMessageW`,
  `GetSystemMetrics`, `SetWindowLongW`, `MessageBoxW`, `DestroyWindow`,
  `MsgWaitForMultipleObjects`, `LoadStringW`, `ExitWindowsEx`,
  `DispatchMessageW`) plus the delay-imported `MessageBoxA` - likely
  needs a real decision on whether `tequila-loader32` should take on a
  `tequila-window`/`tequila-runtime` dependency for genuine GUI
  integration, rather than something this crate should decide
  unilaterally.

# Next step: seven more real RootsMagic-12-Setup.exe imports bound
# (GetModuleFileNameW, CompareStringW, GetVolumeInformationW,
# VariantChangeType, ConvertStringSecurityDescriptorToSecurityDescriptorW,
# GetLocaleInfoW, GetDateFormatW, FormatMessageW); the real installer's
# complete remaining import gap now fully enumerated, including a
# delay-import cluster objdump never showed

## Ground truth via a throwaway probe against the real installer, not a guess

Asked which way to spend a session aimed at moving the project from
50% (phase 0-10 of 22 done, per `docs/VERSIONING.md`) toward 75%;
chose to grind the kernel32/user32/ADVAPI32 import backlog rather than
guess at phase credit or attempt Phase 11's Windows-VM-dependent work.

Rather than guess which import to bind next from a static read of the
code, built a throwaway `#[ignore]`d test that wires up every
currently-bound cluster and runs the real
`~/rootsmagic-wine-test/RootsMagic-12-Setup.exe` through
`load_and_run_with_imports`, reading its path from an env var (no
guest-providable path to it exists, the same reason
`bind_standard_dynamic_loading`'s own test drives `LoadLibraryA`
directly from Rust instead). First run surfaced `UnresolvedImport {
module: "kernel32.dll", function: "CreateProcessW" }` - confirming
`bind_imports` resolves the *entire* import table strictly and eagerly
at load time (any single unresolved import anywhere fails the whole
load, regardless of whether the guest ever calls it), so the real
remaining gap is everything still unbound across all five imported
DLLs, not just whichever one is reported first.

Enumerated that complete gap two ways: `objdump -p` plus a
name-extraction pass against every `self.bind`/`self.bind_with_outcome`
call in `lib.rs`, and - after the ordinary import table was fully
stubbed and the *next* `UnresolvedImport` named a function
(`GetLogicalProcessorInformation`) that objdump's own dump never
listed at all - Python's `pefile`, which showed why: this installer
also carries a **Delay Import Directory** (`kernel32.dll!
GetLogicalProcessorInformation`, `kernel32.dll!GetNativeSystemInfo`,
`user32.dll!MessageBoxA`), a second, separate import cluster objdump's
installed binutils version doesn't decode at all. Confirmed the full,
final gap is real by stubbing every single name in the probe test
(real signature, argc, and a `|_| 0` body) and rerunning: the image
then resolved completely and actually *ran*, reaching a genuine guest
`AccessViolation` at `eip: 0` - i.e. import resolution is no longer
the blocker at all once every name below is bound to *something*, even
a wrong stub. (Probe reverted immediately after each finding, per this
project's own standing practice of never committing throwaway
diagnostics.)

## Bound this session, each with a real fixture + test, Wine-source-verified

- **`GetModuleFileNameW`** - the placeholder `"C:\a.exe"` path for the
  self module (matching `GetCommandLineA/W`'s own `"a.exe"`
  precedent); reverse-scans `library_names` for other handles; real
  Vista+ truncation (always NUL-terminates, returns `nSize` itself on
  a too-small buffer, not the needed length).
- **`CompareStringW`** - ASCII-only `NORM_IGNORECASE` folding, sharing
  `read_units`/`casemap_ascii` (hoisted out of `CompareStringOrdinal`'s
  closure to reach both); a named gap for real locale collation.
- **`GetVolumeInformationW`** - plausible NTFS-shaped values (empty
  label, `"NTFS"`, 255 max component length, the real
  `FILE_CASE_SENSITIVE_SEARCH|FILE_CASE_PRESERVED_NAMES|
  FILE_UNICODE_ON_DISK|FILE_PERSISTENT_ACLS` flags), following
  `GetDriveTypeW`'s own "report what a guest expects" precedent.
- **`VariantChangeType`** - `VT_I4`/`VT_R8`/`VT_BOOL`/`VT_BSTR`/
  `VT_EMPTY` conversions through an internal numeric/bool/string union,
  confirmed against Wine's `variant.c`/`vartype.c` - `VT_BOOL<->VT_BSTR`
  renders the real `"True"`/`"False"` text, not `"-1"`/`"0"`;
  unsupported targets return real `DISP_E_TYPEMISMATCH`.
- **`ConvertStringSecurityDescriptorToSecurityDescriptorW`** - no real
  SDDL grammar at all (a named, deliberate gap - this loader enforces
  no ACLs anywhere); validates `SDDL_REVISION_1`; returns a minimal,
  structurally real 20-byte self-relative `SECURITY_DESCRIPTOR`
  (`Control=SE_SELF_RELATIVE`, every offset zero), reusing
  `ConvertSidToStringSidW`'s own `local_alloc_sizes` pattern.
- **`GetLocaleInfoW`** - a fixed table of ~17 common `LCTYPE`s (decimal/
  thousands separators and grouping, short/long date patterns, list/
  date/time separators, AM/PM designators, country/language names in
  English and ISO form, the real ANSI code page 1252), every constant
  confirmed against Wine's `winnls.h`; only the one real `LCID_EN_US`
  this loader commits to everywhere else; `LOCALE_RETURN_NUMBER` always
  fails (a named gap); `cchData == 0` reports the required size.
- **`GetDateFormatW`** - exactly the two real patterns
  `GetLocaleInfoW` above already commits to (`DATE_LONGDATE` ->
  `"dddd, MMMM d, yyyy"`, otherwise -> `"M/d/yyyy"`); `lpDate == NULL`
  reuses `GetLocalTime`'s own `localtime_r` call; a non-NULL
  `lpFormat` (a custom picture string) always fails - no general
  date-picture formatter exists in this crate (that logic lives in
  `tequila-runtime`'s `behaviors::time::picture`, a dependency this
  crate should not take on just for this one binding).
- **`FormatMessageW`** (new `bind_standard_error_messages` cluster) -
  `FORMAT_MESSAGE_FROM_SYSTEM` only, a fixed table of real, long-stable
  Windows system error strings (each ending in the real `"\r\n"`); a
  code outside the table fails rather than fabricating text;
  `FORMAT_MESSAGE_ALLOCATE_BUFFER` is honored for real, allocating
  through the same `local_alloc_sizes` table `LocalAlloc` itself
  shares. `FORMAT_MESSAGE_FROM_HMODULE`/`FROM_STRING` are a named gap.

Each landed as its own commit: real fixture (`tests/pe32/entry_*32.c`,
built via `tools/build-pe32-fixtures.sh`), a `#[test]` asserting the
fixture's own `0x600DF00D` success sentinel (never a partial check),
`cargo clippy --all-targets` showing only the same 3 pre-existing,
unrelated `tequila-pe` warnings throughout, and `cargo test --workspace
--release` climbing from 618 to 624 passed (1 ignored throughout).

## What's still missing, named rather than guessed around

Even with every import above bound, the real installer does **not**
fully load yet. The full remaining gap, confirmed by the stub-probe
above:

- **`CreateProcessW`** (kernel32) - real child-process spawning; a
  large, separate feature, not "grind" work.
- **`user32.dll`'s entire GUI surface** (`CreateWindowExW`,
  `TranslateMessage`, `CallWindowProcW`, `PeekMessageW`,
  `GetSystemMetrics`, `SetWindowLongW`, `MessageBoxW`,
  `DestroyWindow`, `MsgWaitForMultipleObjects`, `LoadStringW`,
  `ExitWindowsEx`, `DispatchMessageW`, plus the delay-imported
  `MessageBoxA`) - real window/message-pump integration; this crate
  has zero dependency on `tequila-runtime`/`tequila-window` by design,
  so this is a real architectural decision to make, not a binding to
  grind out.
- **`RaiseException`** - dispatching a *software*-raised exception
  into the existing `dispatch_seh`/`FaultFrame32` SEH machinery needs
  the caller's full register state (`eax`/`ebx`/`ecx`/`edx`/`esi`/
  `edi`/`ebp`) at the raise point, which nothing in `Gate`'s dispatch
  currently captures (only `esp`/the return address, via
  `current_frame()`) - a real, new capability, not a quick add.
- **`VerSetConditionMask`/`VerifyVersionInfoW`** - confirmed against
  Wine's `ntdll/version.c`: every real `VER_*` condition packs into
  bits 0-23 of the 64-bit mask, so the true value always fits in EAX
  alone - but `tequila-abi32`'s own `resume32_addr` stub
  (`mov esp, edx; jmp ecx`) always clobbers EDX with the resumed
  guest's new ESP, which is exactly the register a real
  `ULONGLONG`-returning `__stdcall` function's caller reads as the
  *high* dword immediately after the call - the ordinary, ubiquitous
  real calling convention for this return type, not a rare corner.
  Shipping this without fixing that would be a real, known-wrong
  result for the single most common use of its return value;
  deliberately left unbound rather than silently wrong. Fixing it
  needs `Gate`'s resume path to stop carrying ESP through EDX (its
  glue assembly has already had two real register-preservation bugs
  in exactly this area per earlier entries in this file) - a genuine
  architecture task for its own session.
- **`EnumCalendarInfoW`** - needs calling *back* into 32-bit guest
  code from a native Gate handler (the callback function pointer a
  real caller supplies); no nested/reentrant `call32` invocation
  exists anywhere in this codebase yet - confirmed by grep, not
  assumed.

# Next step: LoadLibraryA/W/ExW and FreeLibrary bound, extending
# GetProcAddress/GetModuleHandleA/W past this loader's own single
# module; found and fixed a real Gate-dispatch self-deadlock along the
# way

## Bound LoadLibraryA/W/ExW/FreeLibrary; GetProcAddress/GetModuleHandleA/W now look past the self module

Asked the user which large architectural feature to design next
(LoadLibraryA/W/ExW, CreateProcessW, the user32.dll surface, or more
smaller wins); chose LoadLibraryA/W/ExW.

`Imports::table` became an `Arc<Mutex<...>>` (aliased `ImportTable`) so
a bound closure can look itself up and build a fresh `Gate` on demand,
without capturing the whole `Imports` struct in a `'static Fn`.
`bind_standard_dynamic_loading` resolves a requested name two ways,
checking this table's own live keys rather than a hardcoded DLL list -
self-updating as more native bindings get added later, not a list that
can quietly drift out of date:

- A name already natively reimplemented here gets a real, inert
  placeholder page at `LoadLibraryA` time; `GetProcAddress` against it
  builds a fresh `Gate` the first time a given function is actually
  asked for, wrapping the same handler closure `bind_imports` would
  have wired into a real IAT slot.
- Anything else is read from disk verbatim (no path translation - this
  loader has none) and mapped through the same path the main EXE
  already used, promoted out of `#[cfg(test)]` as `load_library_image`.

Real name-based refcounting throughout: a second `LoadLibraryA` for an
already-loaded name reuses the same handle and bumps its refcount;
`GetModuleHandleA`/`W` look the name up with no refcount of their own,
matching real Windows; `FreeLibrary` really unmaps a `Real` library
once its count reaches zero, and also forgets its name from
`library_names` so a later `LoadLibraryA` genuinely remaps rather than
handing back a stale handle into freed memory (caught and fixed before
ever building, not after).

`DllMain` is deliberately never called: running it would need a nested
32-bit excursion on the same host thread, which `FsExcursionState`'s
single in-flight slot cannot do safely - named here as an open gap
rather than guessed around, the same way every other honest gap in
this project is.

While testing the native-module path (a guest genuinely calling
`LoadLibraryA("KERNEL32.dll")` then `GetProcAddress` for a function,
then actually calling the result), hit a real deadlock: 0% CPU, blocked
forever. Root cause, found by first ruling out a Rust-level lock order
problem (a pure-Rust `call_import`-based version of the same sequence
did *not* hang) and then reading `tequila_gate_dispatch` itself -
`GATES`'s own lock was held for the *entire* duration of a handler's
call, not just its lookup. A handler that itself calls `Gate::new`
(exactly what on-demand native `GetProcAddress` does) tries to lock
`GATES` again on the same thread while dispatch still holds it -
`std::sync::Mutex` is not reentrant, so that is an unconditional
self-deadlock, not a race. Fixed in `tequila-abi32` by storing each
`GateEntry` behind an `Arc` and cloning it out (a cheap refcount bump)
while briefly holding the lock, then dropping it before calling the
handler - matching `Gate`'s own doc, which already promised nested gate
calls were supported. Committed separately from the feature itself,
since it is a real, generally-applicable fix with nothing LoadLibrary-
specific about it.

New fixture `entry_loadlibrary_native32.c` drives the native path
through a real guest CPU end to end. The real-file path has no
guest-providable fixture equivalent - a guest compiled ahead of time
cannot know this host's real checkout location, and this loader has no
argv/file-origin concept a fixture could discover at run time either
(see `GetCommandLineA/W`'s own entry below) - so it runs directly from
Rust via `call_import`, with a real, `env!("CARGO_MANIFEST_DIR")`-based
host path to `entry_getprocaddress32.exe` (no DLL-shaped fixture
needed: `load_library_image` never checks the `IMAGE_FILE_DLL` bit, and
an EXE-shaped image with real exports maps/relocates/protects no
differently than a DLL-shaped one would), checked against independently
re-derived export addresses rather than trusting `GetProcAddress`'s own
arithmetic to check itself.

`tequila-loader32` gained 2 more tests (64, was 62); `tequila-abi32`'s
own 38 tests still pass unchanged; full workspace build/test, debug and
release, clean.

## Bound GetCommandLineA/GetCommandLineW - a real design fork, checked in on first

This loader has never had to answer "what is my own command line" at
all - `load_and_run`/`load_and_run_with_imports` take raw PE bytes,
never a path, and nothing anywhere threads real argv through either.
Rather than quietly invent a fictional real-looking path, asked the
user directly: fabricate a placeholder (no API change), thread a real
path through this crate's own public API (a real, larger change), or
skip it. Chose the placeholder - a fixed, openly synthetic `"a.exe"`,
no arguments, documented as a named fiction rather than ground truth,
since a real command line genuinely does not exist here to report.

Both variants share one real backing page per `Imports` table,
allocated once the first time `bind_standard_process_info` runs, not
a fresh allocation leaked on every call - matching real Windows's own
documented process-lifetime-scoped pointer contract. New fixture
`entry_getcommandline32.c`: both variants report the same five real
characters, NUL-terminated, and the same pointer on a second call.
`tequila-loader32` gained 1 more test (62, was 61); full workspace
build/test, debug and release, clean.

## Bound VirtualQuery/VirtualQueryEx to a real MEMORY_BASIC_INFORMATION

Fetched and read the real Wine source (`dlls/ntdll/unix/virtual.c`'s
`fill_basic_memory_info`/`get_basic_memory_info`) rather than guess at
the MEM_FREE case's own field values — confirmed `Protect ==
PAGE_NOACCESS`, `AllocationBase`/`AllocationProtect`/`Type` all `0`,
and `RegionSize` running to the next real mapped view (or the address
space's own ceiling) before writing a line of the binding itself.

For an address inside `bind_standard_heap`'s own tracked
`VirtualAlloc`/`HeapAlloc` table, `BaseAddress`/`AllocationBase` and
`Protect`/`AllocationProtect` all come from that table's own single
stored value — correct, not a coincidence, since that same table's
`VirtualProtect` only ever re-protects a tracked region as a whole,
never splits it, so a tracked allocation's creation-time and current
protection are always identical here. For any other real address
(image sections, stack, TEB, trampoline — everything `VirtualAlloc`
never touched), `/proc/self/maps` — the same real, kernel-ground-truth
parse this crate's own `perms_at` test helper already trusted —
supplies the real region's own base, size, and protection directly;
`State`/`Type` are always `MEM_COMMIT`/`MEM_PRIVATE`, since every real
mapping this whole loader ever makes already is (confirmed in
`tequila_abi32::trampoline`'s own doc). `VirtualQueryEx` only honors
`GetCurrentProcess`'s own pseudo handle — this loader tracks no other
real process, the same genuine gap `GetExitCodeProcess`'s own doc
already names.

One named, accepted gap: real Windows reports one common
`AllocationBase` across an image's several separately re-protected
sections (one original `mmap`, several later sub-range `mprotect`
calls for each section's own protection); this loader keeps no record
of that original, larger mapping by the time `VirtualQuery` runs, so
each section is reported as if it were its own separate allocation —
wrong only for `AllocationBase`/`AllocationProtect`, never for the
fields a real "is this address accessible" probe actually needs
(`BaseAddress`/`RegionSize`/`Protect`/`State`/`Type`), and a field no
fixture this loader ships depends on.

New fixture `entry_virtualquery32.c`: a tracked region's own base and
middle (both report the same region base/size, not the queried
address), after a real `VirtualProtect` change, a genuinely unmapped
address (`MEM_FREE`/`PAGE_NOACCESS`), `VirtualQueryEx` on
`GetCurrentProcess`'s own pseudo handle and on any other handle
(fails), and a `dwLength` too small for the real struct (fails too).
`tequila-loader32` gained 1 more test (61, was 60); full workspace
build/test, debug and release, clean; `cargo clippy -p
tequila-loader32 --all-targets`: no new warnings.

Not done: the `AllocationBase` gap just named; `GetCommandLineW`'s own
still-open design question (nothing threads guest argv through
`load_and_run_with_imports` yet); `LoadLibraryA`/`LoadLibraryW`/
`LoadLibraryExW`; `CreateProcessW`; the whole `user32.dll` surface; the
still-unresolved `tequila-abi32` mmap/munmap-volume-during-excursion
`SIGSEGV` finding from several entries ago; and everything else a real
application beyond this handful of fixtures would actually call.

## Previous entry: made tequila-abi32/tequila-loader32 thread-safe for real concurrent 32-bit guest threads

Across several commits (`0435ed3` through `d88851b`), made the guest
thread story real end to end: a guest can now genuinely create,
suspend, resume, and synchronize more than one 32-bit thread at once,
and the handful of Win32 primitives that only ever made sense once
more than one thread existed (`CRITICAL_SECTION`, `WaitForSingleObject`
on an event, `ExitProcess`'s own process-wide teardown) are real rather
than single-thread stand-ins. None of this touched `next_step.md` as
it went — that entry caught it up in one pass, after the fact, rather
than reconstructing several sessions' worth of individual entries with
invented blow-by-blow detail this log does not actually have for them.

## Made tequila-abi32 thread-safe for real concurrent 32-bit calls

The crate's own `CALL_LOCK`, which had serialized every `call32`
excursion across the whole process, is gone. Three genuinely shared
resources each needed their own per-thread (or kernel-synchronized)
fix, each with its own concurrency test: the exit trampoline
(`trampoline::singleton_stub`, now one page per host thread, not one
shared resume-address slot two threads could race on), the guest `FS`
base's LDT entry (`tls32::install_ldt_entry`, now one entry per host
thread via `modify_ldt(2)`, not the single fixed entry every thread
used to fight over), and a hardware fault's own asynchronous `FS`
fixup (`fault32::FsExcursionState`, found per-thread via a pointer
carried through `R13` for the excursion's whole duration, not a single
process-wide flag and stashed value). Also fixed a real, separate
RBX/RBP/RDI/RSI save/restore bug in `asm.rs` that register-pressure
changes elsewhere in this same change finally exposed.

## Added real per-thread suspend/resume to tequila-abi32

The obvious `SIGSTOP`/`SIGCONT` design does not work on Linux:
stop/continue signals are always process-wide "group-stop" even when
sent to one specific thread via `pthread_kill` — discovered via a
real, reproduced deadlock in `SuspendThread`'s own first test
(suspending a worker thread hung the entire test process, this same
one included, with nothing left running to send the matching
`SIGCONT`). The real mechanism instead: a new `suspend32` module,
using an ordinary catchable signal (`SIGUSR1`) whose handler blocks
the *interrupted thread itself* on a private POSIX semaphore
(`sem_wait`/`sem_post`, the two operations POSIX actually documents as
async-signal-safe, unlike `Mutex`/`Condvar`) until a matching
`SuspendToken::resume`.

Fixing this also surfaced a second, real, previously-undiscovered
latent bug in the *existing* fault-handling code: both the new
suspend entry trampoline and the pre-existing `tequila_fault32_entry`
blindly trusted `R13` as a valid `FsExcursionState` pointer whenever
reached at all — true for a hardware fault, which can only ever land
mid-excursion, but not for this new signal, which can land at any
point in a thread's life. A real, reproduced `SIGSEGV` (root-caused via
`coredumpctl`/`gdb` core-dump analysis) proved it. Fixed by checking
`CS` (via a new `CSGSFS_GREG_OFFSET`) in both trampolines before ever
reading `R13` at all — the one field the kernel's signal delivery
always reports accurately regardless of what else is in flight.

## Bound CreateThread/SuspendThread/ResumeThread/GetExitCodeThread

`tequila-loader32`'s `CreateThread` spawns a real second host thread
per guest thread, replicating what `load_and_run_with_imports` already
does for the main one (fresh guest stack, TEB/TLS block, real
`lpThreadId`/suspend-token registration before the guest ever sees the
handle). `SuspendThread`/`ResumeThread` use the new suspend primitive
directly; `CREATE_SUSPENDED` reuses the exact same token for its own
pre-start gate rather than a second mechanism. Also fixed two bugs
along the way: an early test design passed raw host stack addresses
truncated to `u32` as guest out-parameters (silently corrupting 64-bit
pointers into garbage 32-bit ones, causing a real `SIGSEGV`), and
`ResumeThread` calling `resume()` unconditionally would have
incorrectly pre-charged the semaphore for a future suspend rather than
only undoing a real outstanding one.

## Made CRITICAL_SECTION real: blocking, recursive, cross-thread

Now that real guest threads exist, the old no-op
`EnterCriticalSection`/`LeaveCriticalSection` (safe only because
nothing could ever actually contend) was a real, dangerous gap.
`RealCriticalSection` (a `Mutex`+`Condvar`, keyed by the guest's own
`lpCriticalSection` address) gives real recursive, blocking,
cross-thread mutual exclusion, verified with a `std::thread::scope`
test proving genuine blocking — not polling — across two real host
threads.

## Ran DLL_THREAD_ATTACH TLS callbacks for each CreateThread, and made GetThreadPriority/SetThreadPriority real per-thread state

Two more gaps only visible once more than one thread existed.
`run_tls_callbacks` split into a thin wrapper plus a `reason`-
parameterized core (mirroring the existing `build_teb`/
`build_teb_with_tls` split), so `CreateThread` now runs every TLS
callback with `Reason = DLL_THREAD_ATTACH` before a new thread's entry
point, not just once for the main thread.

`GetThreadPriority`/`SetThreadPriority` turned out to be not just
incomplete but actually wrong: a single shared `AtomicI32` meant one
thread's own `SetThreadPriority(-2, ...)` ("my own thread") would leak
into a *different* thread's own `GetThreadPriority(-2)` read. Fixed
with a per-`ThreadRecord` scalar resolved through a new
`MY_THREAD_RECORD` thread-local, set once when a created thread's own
closure starts.

## Made WaitForSingleObject on an event really block and really wake

An unsignaled event's wait used to return `WAIT_TIMEOUT` immediately,
ignoring `dwMilliseconds` entirely — honest while nothing else could
ever signal it, a real, fixable gap once a different thread's
`SetEvent` could. `EventState` gives every event a real `Mutex<bool>` +
`Condvar`; `SetEvent` notifies it; an unsignaled wait genuinely blocks
up to the real timeout (or forever for `INFINITE`). `entry_syncevents32.c`'s
own `INFINITE` wait on a never-signaled event (relying on the old
immediate-timeout behavior) would now hang forever, so it was changed
to a real, bounded 50ms wait instead; real cross-thread wake is proved
at the Rust test level, where a real second thread exists to prove it
with.

## Added real cross-thread excursion termination, and used it to make ExitProcess/TerminateProcess/unhandled exceptions stop every thread

The last, and largest, gap: `GateOutcome::Exit` (`ExitProcess`'s own
mechanism) only ever abandons the excursion the gate call itself was
reached through — never a *different* thread's. A new `tequila-abi32`
module, `terminate32`, gives one real host thread a way to stop a
different one's excursion from outside: a new signal (`SIGUSR2`)
reuses `fault32`'s own redirect-to-`exit32_addr` trick when the target
is genuinely mid-excursion (filing a new `FaultKind32::Terminated`
frame first, so the existing `*_catching_faults` wrappers pick it up
with no change of their own), or, when it is not, sets a persistent
per-thread mark that every later `*_catching_faults` call checks
before ever starting a new excursion.

`tequila-loader32`'s `terminate_other_threads` walks the threads table
and calls this against every other thread; `ExitProcess`/
`TerminateProcess` call it before returning their own `GateOutcome::
Exit` (`ExitThread` correctly does not — it really does only end its
own caller), and so does every place that already handles an unhandled
fault (`CreateThread`'s own entry-point/TLS-callback fault paths, and
`load_and_run_with_imports`'s own main-thread path), once `dispatch_seh`
has failed to resolve it — the same real "an unhandled exception ends
the whole process" contract real Windows documents for both. Two new
tests prove the real effect: a worker thread's own infinite loop
genuinely stops, with a dedicated exit code, when a different thread
calls `ExitProcess` or hits its own unhandled exception.

Known, honest gap, named in `terminate32`'s own module doc: a thread
parked in `CREATE_SUSPENDED`'s pre-start gate, or already suspended,
is blocked in an ordinary `sem_wait` that retries on `EINTR` by
design — this signal marks it terminated but does not wake it, so it
can outlive process teardown rather than unwind promptly. Costs
nothing beyond one lingering real host thread, since
`tequila-loader32`'s own image memory is already unconditionally
leaked once any thread has ever been created.

Every commit in this whole arc was verified the same way: `cargo
build`/`cargo test`/`cargo clippy --all-targets` on each touched
crate, debug and release, repeated (5+ times for anything
signal/timing-sensitive) with no flakiness observed, plus a full
`cargo build --workspace`/`cargo test --workspace` pass at the end
with no regressions and the same three pre-existing, unrelated
`tequila-pe` clippy warnings throughout.

Not done: a thread parked in `CREATE_SUSPENDED`/already suspended at
the exact moment of a real process teardown (named above); the
still-unresolved `tequila-abi32` mmap/munmap-volume-during-excursion
`SIGSEGV` finding from several entries ago (only ever reachable by a
test that is already failing, so still not blocking anything shipped);
`GetCommandLineW`/`GetStartupInfoW`'s own still-open design question
(nothing threads guest argv through `load_and_run_with_imports` yet);
`LoadLibraryA`/`LoadLibraryW`/`LoadLibraryExW`; `CreateProcessW`; the
whole `user32.dll` surface; `VirtualQuery`/`VirtualQueryEx`; and
everything else a real application beyond this handful of fixtures
would actually call.

## Previous session: real per-monitor DPI awareness, the D3D9 leak, and the pedigree click-routing investigation

Picked up all three bugs the previous live-desktop session found (see
`last_completed_step.md`'s "Three real bugs" entry) and, in two
commits (`176877f`, `5e1318f`), shipped the real-DPI-awareness feature
that was explicitly scoped out before, plus a real fix for the D3D9
resource leak. The third bug (the pedigree view's click/double-click
misfire) is still open, but is now characterized far more precisely
than before: it is conclusively **not** a Tequila input-routing bug.

## Fixed and committed: font/UI size (former "Bug 1")

`DisplayHost` gained a `dpi()` method (default 96, so headless and every
existing test are unaffected); `tequila-display-linux` reports the
desktop's real DPI and no longer does its own bitmap-doubling ("TQ53").
`GetDeviceCaps`'s `LOGPIXELSX`/`LOGPIXELSY`, `SPI_GETNONCLIENTMETRICS`,
`GetDpiForMonitor`, and Direct2D's `GetDesktopDpi` all report that real
DPI instead of a hardcoded 96 (commit `176877f`).

That alone was **not** sufficient — confirmed live, text still looked
small — because Direct2D render targets draw in DIPs that are supposed
to be scaled to device pixels by the target's own DPI (`SetDpi`, default
the desktop DPI), and that scaling step was a complete no-op: `SetDpi`
did nothing, and `FillRectangle`/`DrawText`/`DrawTextLayout`/
`DrawGlyphRun` all treated DIP coordinates as device pixels outright.
Added real per-render-target DPI tracking and scaled every DIP-space
value in that draw path (commit `5e1318f`). Live screenshot comparison
confirmed the result: a measurably 100%-nearest-neighbor-doubled bitmap
became genuine native-resolution anti-aliased text, visually matching
real Wine's rendering of the same screen.

Non-client frame sizes (caption height, borders, scrollbars,
`tequila-window/src/metrics.rs`) and the double-click hit-tolerance
(`tequila-window/src/input.rs`, formerly a flat 16px fudge) now scale
with the real DPI too, closing out the tolerance-widening half-fix from
`a5320c0`.

## Fixed and committed: "cannot create Direct3D device/surface" (former "Bug 3")

Implemented for real in commit `5e1318f`, per the previous session's own
root-cause and fix plan: `D3d9Resource` gained a `refcount: u32` field;
`AddRef`/`Release` (vtable slots 1/2 in
`crates/tequila-runtime/src/behaviors/graphics.rs`'s
`d3d9_resource_method`) now actually track it, and `Release` reaching
zero removes the resource from `state.d3d9_resources` and calls
`state.space.release()` on its backing reservation. Not independently
re-verified against a dedicated long-running repro this session (the
D3D9-exhaustion symptom didn't reappear during the extensive live use
below, which is itself informative, but isn't a controlled test).

## Still open, now precisely scoped: pedigree click-routing bug (former "Bug 2")

The user's live testing repeatedly showed the pedigree tree's
double-click (and right-click) sometimes opening a search/"command
palette" window instead of Edit Person or a context menu — anywhere from
"only the root person works" to "almost everything works" to "clicking
anywhere opens it," inconsistently, across different test runs including
**the unmodified pre-session baseline** (commit `27a7098`, confirmed by
having the user test a build checked out to that exact commit) — so this
is pre-existing, not something this session's DPI/D3D9 work caused or
worsened.

**Decisive finding this session**: added a temporary `eprintln!` in
`crates/tequila-runtime/src/behaviors/input.rs`'s `PointerButton` arm
(right after computing `target`/`is_double`, before the message is
chosen) logging the click point, resolved target `hwnd`, its window
rect, `CS_DBLCLKS`, tolerance, and whether `double_click()` returned
true. Across ~30 logged clicks/double-clicks during live use, **every
single double-click was correctly detected and delivered as
`WM_LBUTTONDBLCLK` (`0x203`) with accurate coordinates, with zero
exceptions.** The pedigree tree has no per-person child `HWND`s — every
click on it resolves to the single top-level window (`0x10024`, rect
`(0,20)-(3640,2336)`); only the right-hand detail panel has real child
controls (small rects like `(1882,1303)-(1958,1327)`, likely scrollbars
via `winbars.rs`). This proves Tequila's message delivery is correct;
**whatever decides "which person is at this point" happens entirely
inside RootsMagic.exe's own FireMonkey canvas code**, using internal
state Tequila doesn't control directly. The diagnostic `eprintln!` was
reverted before committing, per this project's practice.

**Next step here**: this needs disassembly of RootsMagic.exe's own
pedigree hit-test/layout routine (not more Tequila-side tracing — that
avenue is exhausted) to find what input it's using that differs from
real Windows. Worth checking first: whatever API(s) it uses to learn the
window's client size/DPI/scale for laying out box positions, since those
are the areas DPI awareness touched this session (even though the bug
predates that work, the same code paths are the most likely place for a
latent, pre-existing divergence to live). `objdump -d --start-address
--stop-address -M intel` on a copy of the real
`~/.wine/drive_c/Program Files (x86)/RootsMagic 12/RootsMagic.exe`
worked well for the crash below; the same approach applies here once a
specific function address is suspected.

## New finding: Edit Person sometimes crashes with an access violation

Discovered incidentally while testing the click-routing bug (Edit Person
opens for some people, not others; when it opens but something is still
wrong, RootsMagic sometimes shows its own "Access violation..." dialog
instead of a populated form). Confirmed via trace (`"behavior":
"EXCEPTION.FAULT.DETAIL"` events) and live screenshots of the error
dialog itself, which is small (420×104px) but perfectly legible when
read at native resolution rather than on a physical HiDPI panel.

Disassembled the exact crash site in the real `RootsMagic.exe`
(`objdump -d /path/to/RootsMagic.exe --start-address=0x14001c160
--stop-address=0x14001c1e5 -M intel`): it is Delphi's auto-generated
"clear this interface field" helper (`_IntfClear`-style) —

```
mov rcx, [rbp+0x28]   ; the saved interface pointer
mov rax, [rbp+0x28]
mov rax, [rax]        ; <- faults here: read the interface's vtable
call [rax+0x10]       ; IUnknown::Release through it
```

The interface pointer being released is bad: one captured instance read
literal address `0x38` (not a pointer at all — looks like a small
integer or uninitialized value stored where an interface pointer should
be); another read a stale-looking heap address (`0x7D2A7C010100` /
`0x76dcd1270100` pattern, consistent with `base + 0x100`-style object
pointers Tequila itself hands out for COM/D3D9/D2D objects, per
`D3D9_RESOURCE_OBJECT`/`FACTORY_OBJECT`-style offsets in `graphics.rs`)
that no longer resolves to a valid vtable by the time it's released. The
call chain passes through one of Tequila's own generated DirectWrite
trampolines, strongly suggesting the bad interface pointer is something
Tequila handed back to RootsMagic — either never fully initialized for
this specific code path, or invalidated later — rather than a
RootsMagic-internal bug.

**Next step here**: with the crash site now pinned down exactly, the
productive next move is a `--trace` run that specifically isolates one
Edit Person open-and-crash cycle (launch, open Edit Person on a person
known to crash, let the dialog appear, close) to see which DirectWrite/
Direct2D API call immediately precedes the bad pointer being stored —
the broader traces this session were too noisy (mixed with everything
else the user was testing) to pin that down conclusively.

## Follow-up (2026-12-29)

Added `--click-surface ID,X,Y[,N]` to the headless CLI so scripted input can
target a non-focused popup surface. This makes RootsMagic's non-activating
Edit menu usable in a deterministic headless run. A copied one-person demo
tree opened the Edit Person view and stayed running for 60 seconds with no
first-chance access violation. That is not the reported failing person or a
populated tree, so it does not close the intermittent-crash issue.

Also hardened DirectWrite interface out parameters: `CreateTextFormat`,
`CreateTextLayout`, both `CreateGlyphRunAnalysis` overloads,
`GetFirstMatchingFont`, and `GetFaceNames` now clear their interface outputs
before work that can fail. This prevents a failed call from leaving an old
stack value in an output slot. The focused run did not reproduce the crash;
qualification against the known failing record remains the next step.

---

Two performance directions are still open from before this session:
critical-section emulation contention
(`crates/tequila-runtime/src/behaviors/critsec.rs`), and the three
pre-existing, unrelated test failures (`tequila-runtime`'s
`a_guest_using_files_directories_and_devices_passes_its_own_checks` and
`lines_rectangles_pixels_and_text_land_where_windows_puts_them`, and
`tequila-window`'s
`invalidating_a_parent_reaches_its_children_unless_it_clips_them`)
remain exactly as documented before, reconfirmed via `git stash`
comparison multiple times this session — not this session's regressions.
This later session ran all three in isolation and as a full suite
(several repeats) and got nothing but passes except one unrelated
`common_dialog` test that failed once under `--lib`'s default
parallelism and passed every other time — consistent with these three
being flaky under some specific parallel scheduling this session never
hit, not fixed; do not take this as a contradiction without
re-confirming under load.

**Critical-section contention: re-investigated, hypothesis revised.**
The `critsec.rs`/`get_or_create` plain-`Mutex<HashMap>` theory this note
used to name is already fixed, and has been since commits `1ce3a37`,
`3435017`, `20adc44` (2026-10-26, well before this file last described it
as "still open" — that line was stale) — critical sections, SRW locks,
condition variables, and events all already have the lock-free fast path
those commits added. A fresh measurement against the real
`Claudia.rmtree` (`strace -f -c` on a plain headless open, `--timeout-ms
20000`) still shows `futex` at ~83-84% of total syscall time (consistent
before and after the fix below), so the contention is real and large,
just not where this file said. Rebuilding with
`CARGO_PROFILE_RELEASE_DEBUG=true` (not a permanent Cargo.toml change,
just an env var for a profiling build) and capturing `strace -f -k -e
trace=futex` gave proper symbol names via `addr2line -f -C -i`. Finding:
the single largest attributed call site (~1500 of ~15000 futex calls, one
run) was `tequila_runtime::behaviors::time::picture`'s per-date-component
`.to_string()`/`format!()` calls — a separate heap allocation for every
pattern letter run, on every date RootsMagic displays, called from many
guest threads concurrently. **Fixed**: rewrote `picture()` to format
each component straight into the output `String` via `write!`
(`std::fmt::Write`) instead of allocating and then copying a temporary
one; `cargo test -p tequila-runtime --lib time::` still passes
(2/2). Re-profiling after the fix confirms `time::picture` is gone from
the futex attribution entirely, but a *different*, similarly-sized
allocation-heavy call site (`library::Lifetimes::unreachable`'s
`Vec<u64>` handling) immediately became the new top entry, at nearly the
same magnitude, and the overall futex percentage did not meaningfully
drop. **Conclusion: this is not one call site's bug, it is glibc's
malloc arena lock contending across many guest threads doing frequent
small allocations concurrently** — removing one allocator-heavy path
just exposes the next one. `time::picture`'s fix is real and worth
keeping regardless, but closing this out for real needs either a
broader sweep of the hottest allocation sites (same `strace -f -k`
method, repeated) or an architectural change (a different global
allocator with per-thread arenas, e.g. jemalloc/mimalloc, which would
fix this class of contention at the root instead of one call site at a
time) — the user's call on which, not assumed here.

**Second confirmation of the same pattern.** Fixed the next attributed
site too: `library::Lifetimes::unreachable()` (`FreeLibrary`'s only
caller) allocated a fresh `Vec`/`HashSet` on every call; FireMonkey
calls `FreeLibrary` often enough that this was ~1500 of ~15000 futex
calls in one run, matching `time::picture`'s old magnitude almost
exactly. Fixed by giving `Lifetimes` persistent `scratch_todo`/
`scratch_live` fields, cleared and reused each call instead of freshly
allocated (`cargo test -p tequila-runtime --lib` and the dedicated
`free_library_releases_references_dependencies_cycles_and_tls` test
both still pass). Re-profiling again: this site is gone too, and a
*third* unrelated allocation-heavy site (`core::str::iter::SplitInternal`
somewhere in string-splitting code) immediately took its place at the
same ~1500-call magnitude. Stopping the sweep here rather than chasing a
fourth site — two fixes in a row each fully replaced by the next
confirms this is the systemic malloc-arena-contention conclusion above,
not a short list of fixable spots. Both fixes are kept (real, verified,
harmless on their own); whether to pursue a global-allocator swap next
is the open decision.

**The malloc-arena-contention theory above is wrong — tested and
disproved, not just undecided.** Tried the global-allocator swap the
previous entry left open: added `mimalloc` as `tequila-cli`'s
`#[global_allocator]` (confirmed actually linked via `nm` showing
`mi_malloc*` symbols), full workspace tests still pass (the 2
`tequila-window` hit-testing failures seen once are pre-existing and
unrelated — reproduced identically with `git stash` on the unmodified
tree too). Re-profiled the identical workload: `futex` still ~82% of
syscall time, ~15,000 calls — statistically unchanged from before the
swap. mimalloc's whole design point is thread-local heaps with no shared
arena lock; if malloc contention were the real cause, this should have
removed it almost entirely. It didn't move at all, which means the
`strace -f -k`/`addr2line` attribution chasing `time::picture`,
`library::Lifetimes::unreachable`, and `core::str::iter::SplitInternal`
across three rounds was very likely misattributing addresses the whole
time (a known hazard with heavily-monomorphized/inlined Rust code and
identical-code-folding in release builds: `addr2line` can report the
wrong one of several merged-identical function bodies). **Reverted the
mimalloc change** — no proven benefit, not worth the dependency.
`time::picture`'s and `library::Lifetimes::unreachable()`'s own fixes
are kept regardless (both still remove real, unnecessary per-call
allocation, verified by passing tests), but neither should be credited
with fixing contention — they didn't, and nothing here should be read
as still pointing at allocation.

**Where this actually leaves the futex question**: the cleanly-resolved,
high-confidence hits from earlier profiling were
`<MessageSignal>::wait_until`/`signal` (`behaviors/state.rs`, used for
cross-thread Windows message delivery) and
`KernelMutex::enter_blocking`'s own genuine blocking branch — both
correctly symbolized with exact file:line, no ambiguity, in every
sample. The likeliest real explanation now is that RootsMagic simply
runs several threads that legitimately block on and wake each other very
often as part of its own normal operation (timers, cross-thread
`SendMessage`, FireMonkey's own internal coordination) — which may not
be a Tequila inefficiency to fix at all, just the real synchronization
cost of accurately emulating a busy multi-threaded Windows GUI
application. Confirming that (versus some other Tequila-side
inefficiency still hiding behind misattributed symbols) would need a
different measurement method than address-based `strace` attribution —
e.g., instrumenting `MessageSignal`/`KernelMutex` directly with a
call-count counter behind an env-gated diagnostic, the same style this
project already uses elsewhere, rather than trusting `addr2line` against
an optimized binary again.

**Did exactly that, confirmed a real fix, and corrected the whole
investigation's methodology.** Added a temporary per-address diagnostic
(`eprintln!` of `&message_signal.lock`/`&message_signal.changed`'s raw
pointers under an env var, reverted before committing) and matched it
against a raw `grep -oP 'futex\(\K0x[0-9a-f]+' | sort | uniq -c` count
from `strace -f`, no symbol resolution at all so no `addr2line`
ambiguity is possible: **one single address accounted for ~62% of every
futex call in the process** (9730 of 15567 in one run), and it is
exactly `MessageSignal::changed`'s Condvar. A second temporary
diagnostic (per-call counters for `signal()`, and for `wait_until()`'s
"resolved without parking" / "actually parked" / "woke up but condition
still false" cases) found the real shape: ~13000 `signal()` calls in one
run, but only ~850 genuine parks and essentially no "woken for nothing"
cases. **Not a thundering herd of wastefully-woken waiters (there are
almost never any waiters) — `Condvar::notify_all()` was issuing a real
`FUTEX_WAKE` syscall on nearly every `signal()` call regardless of
whether anyone was waiting at all.**

Considered and rejected splitting `MessageSignal` by subsystem first
(window/paint/input/dialog/thread/place each got their own signal,
mirroring the critical-section/SRW per-object fast path): `wait_until`'s
other caller, `wait_with_timers` (backs `GetMessage`/`WaitMessage`), has
a condition that is *supposed* to be woken by input, paint, timers, and
more all at once by design — real Windows `GetMessage` semantics are
genuinely a confluence of everything. Splitting that naively risks a
hung message loop, a correctness bug far worse than slow polling, for
uncertain benefit. Not attempted.

**Fixed instead**: gave `MessageSignal` a `waiters: AtomicUsize`,
incremented only while its own lock is held, immediately before
releasing it to park, decremented only after re-acquiring it on wake;
`signal()` now checks it and skips `notify_all()` entirely when nobody
is parked. Safety argument: any thread `signal()` could possibly need to
wake has already incremented this counter before it could have released
the lock for `signal()` to acquire in the first place (mutex exclusion
already enforces that ordering), so reading the counter after dropping
the guard can never see a stale zero while a real waiter is parked —
it only skips the syscall in cases where skipping provably cannot drop
a wakeup. `cargo test -p tequila-runtime --lib`, `-p tequila-cli --test
run`, and `cargo test --workspace` (3 full repeats, watching for any new
flakiness from touching core synchronization) all pass identically to
baseline (same pre-existing, unrelated 2 `tequila-window` hit-testing
failures each time).

Re-profiled: futex call count dropped from ~15000-15500 to ~4566-5718
across two runs (roughly a 65-70% reduction, consistent both times) --
confirms the fix works exactly as intended. **But `strace -c`'s "% time"
figure this whole investigation anchored on (the original "84% of
syscall time is futex") barely moved (~84-86%).** That is the
investigation's real methodology lesson, not another wrong-hypothesis
entry: `strace -c`'s time accounting for a *blocking* syscall includes
every moment a thread spends genuinely, harmlessly idle inside it, not
just real CPU/contention overhead. An idle `GetMessage`-waiting thread
in a GUI app is supposed to spend nearly all its life blocked in
exactly this kind of call -- that is correct behavior, not a bug, and
it will dominate a "% time in futex" number regardless of whether
anything is actually wrong. The 84% figure that kicked off this entire
performance thread was most likely never evidence of a real problem by
itself; the call-count reduction just measured is the legitimate,
verified result, and a wrong a metric is likely why mimalloc and the
allocation fixes looked like they "didn't help" by the same yardstick
even where they were real (allocation count, like this fix's call
count, is a sound metric; aggregate blocking-syscall time share, for a
mostly-idle multi-threaded GUI app, is not). Future perf work on this
process should measure call counts, CPU time (`perf` if available, or
`/usr/bin/time`'s user+sys split), or actual wall-clock latency on a
specific user-visible action -- not `strace -c`'s time percentage.

---

Linux has an embedded GTK3 picker with all filters visible in one dialog,
case-insensitive `*`/`?` matching, active filter index return, and native save
overwrite confirmation. The Zenity fallback maps `*.*` to `*`, expands ASCII
case variants, broadens non-ASCII letters to `*`, and broadens long patterns.
The picker opened from native WordPad in Xephyr and showed its filter
selector; end-to-end filter switching and overwrite confirmation still need
qualification. Exact Windows wildcard and non-ASCII case parity are also
unverified. Windows-oracle RichEdit evidence is outstanding. Keep unsupported
RTF destinations/controls and
non-CP1252 code pages explicit; font-specific encodings and extended format
properties should follow exercised application needs. Default formatting now
has separate state, but SCF_WORD remains outside the model. RichEdit
EM_SETSEL/EM_GETSEL and EM_EXSETSEL/EM_EXGETSEL now convert between UTF-16
offsets and the scalar-based edit model; offsets inside a surrogate pair
clamp to its preceding boundary.

The common-dialog adapter now fills `lpstrFileTitle` with the selected leaf
name for A/W calls when the optional caller buffer is large enough. A too-small
title buffer is left untouched to avoid writing past guest memory; Windows
parity for that edge case is not yet qualified.

Common-dialog A strings now decode and encode Windows-1252, including the
0x80–0x9F punctuation range, for initial paths, titles, filters, selected
paths, and custom-filter writeback. Other active ANSI code pages remain
unsupported, and this mapping has not been checked against a Windows oracle.

**The `common_dialog.rs` CP1252 table (`CP1252_HIGH`, the 0x80-0x9F
range) was checked and is exactly right** -- it's not actually a
Windows-oracle question, since it's a fixed, published standard (the
same 32-code-point mapping WHATWG/Unicode.org document for
windows-1252), independent of any particular Windows build. Verified
byte-for-byte against that published table. One real, separate gap
found while looking: `encode_cp1252`'s fallback for an unmappable
character is a literal `'?'`, but Windows' own `WideCharToMultiByte`
defaults to "best-fit" substitution instead (curly quotes to straight
quotes, en/em-dash to hyphen, etc. -- documented Win32 behavior, not
oracle-dependent either). Not fixed yet: it's a real discrepancy but a
narrow one (only visible if a path/title/filter string ever contains one
of those typographic characters), and the ellipsis case (`…` to three
literal periods) doesn't fit the current one-char-in/one-byte-out
function shape, so a proper fix needs a small signature change first.

Separately looked at the Zenity-fallback/native-GTK3-picker wildcard
matching (`gtk_patterns` in `tequila-host-linux/src/files.rs`, and
`windows_glob` in `tools/tequila-file-dialog.py`, the GTK3 helper the
native picker actually uses for matching -- not GTK's own
case-sensitive `add_pattern`). Both already handle the semantics that
matter for a modern app's filter strings: case-insensitive match,
`*.*` to `*`, `*`/`?` wildcards, literal (non-fnmatch) bracket
characters, per Microsoft's own documented filter rules (already cited
above). There's a deeper, genuinely obscure quirk beyond that: NT's
`FsRtlIsNameInExpression`/legacy `FindFirstFile` wildcard matching has
special-cased 8.3-compatibility translations (`DOS_STAR`, `DOS_QM`,
`DOS_DOT`) for patterns with a trailing `?` or a bare `*.` with no
following extension -- real, documented Windows behavior, but one that
only bites a pattern RootsMagic has no reason to ever generate.
RootsMagic's own "Current File" panel (confirmed on screen via a
headless `--dump-frame` capture of `Claudia.rmtree`) shows its native
format is the plain, fixed `.rmtree` extension; tried to directly
observe its actual `GetOpenFileName` filter string by clicking through
to Files -> "Open a RootsMagic file" under
`TEQUILA_FILE_DIALOG_TRACE=1`, but the click never actually landed (no
`FILE-DIALOG` trace line fired across several attempts, same
already-documented FireMonkey click-routing unreliability as the Edit
Person investigation, not a new bug). Given that and the fixed-extension
evidence already in hand, implementing the DOS_STAR/QM/DOT legacy
quirk isn't worth it without concrete evidence it's ever exercised --
recorded here so a future session doesn't have to re-derive this.

## Two of the "pre-existing flaky" tests this file used to list are fixed; one was never actually flaky

Picked up the flaky-test backlog this file had been carrying. Found a
new one along the way (`common_dialog::tests::filter_input_is_bounded_
and_rejects_unreadable_or_incomplete_pairs`, seen failing in a full
`cargo test --workspace` run) and traced it to a real, reproducible
cause: the test reserves one page via `host.reserve(4096, None)` and
assumes the page right after it is unmapped, to make an out-of-bounds
read fail as expected. That assumption only holds by luck -- a small
standalone repro (64 threads, each doing an unhinted anonymous
`mmap(NULL, 4096, ...)`, no Tequila code involved) landed 54 of 64
page-adjacent, confirming this is the Linux kernel's ordinary placement
behavior under concurrent allocation, not a rare coincidence. Any other
test in the same binary calling `reserve(_, None)` concurrently
(Rust's test harness runs `#[test]`s in parallel by default) can end up
owning that "unmapped" neighbor page, making the OOB read spuriously
succeed. Fixed by having the test reserve two pages and leave the
second at `reserve`'s own default `PROT_NONE`, so the neighbor it
depends on being unmapped is its own, not whatever the kernel happened
to place next to it.

Of the three tests this file previously named flaky,
`a_guest_using_files_directories_and_devices_passes_its_own_checks` is
unrelated to the above (real filesystem I/O against a fixture
directory, not `reserve`) and wasn't investigated further this round.
But the other two named here as a pair,
`lines_rectangles_pixels_and_text_land_where_windows_puts_them` and
`invalidating_a_parent_reaches_its_children_unless_it_clips_them`,
turned out to not be the real story: the two tests actually seen
failing together in every one of several `cargo test --workspace` runs
this session were a *different* pair,
`tequila-window`'s own `hit_testing_finds_the_deepest_visible_topmost_
window` and `hit_testing_passes_through_a_transparent_window_to_the_
one_beneath` -- and unlike the `common_dialog` case, these failed
**100% of the time even run completely alone** (`cargo test -p
tequila-window --lib hit_testing_finds_the_deepest_visible_topmost_
window`, nothing else in the process). Not flaky at all: a real,
deterministic bug, previously misdiagnosed as a timing-sensitive flake
because it had only ever been seen inside noisy full-workspace runs.

The bug: `BEHAVIOR_LEDGER.md` documents the actually-researched Windows
behavior plainly -- "Z-order among children is creation order, first on
top: Windows puts a new child at the bottom" -- and `children()`'s own
doc comment agrees (it returns topmost-first, which is oldest-first).
But `window_at()`'s child hit-test loop called
`self.children(here).into_iter().rev()`, which turns that into
newest-first -- backwards. It looks like a straight copy-paste from the
`owned_by` loop just above it in the same function, where `.rev()` is
*correct* (owned popups, unlike children, really are newest-on-top, per
the ledger's separate "top-level windows go newest first" -- a
different rule for a different relationship, and the two loops needed
opposite treatment but got identical code). Fixed by dropping the
`.rev()` from the children loop and correcting its comment, which had
also asserted the backwards rule as fact.

Both fixes verified with 5 consecutive clean `cargo test --workspace`
runs (previously: the `common_dialog` failure was intermittent under
full-suite parallelism, and the two hit-testing failures were
constant). `a_guest_using_files_directories_and_devices_passes_its_own_
checks` remains open and is now the only originally-listed item still
unexplained; the other two originally-listed names apparently never
matched what was actually failing.

## Follow-up (2026-12-30): the Edit Person crash still doesn't reproduce headless, now against the real populated tree, including repeated open/close

Picked up the "qualification against the known failing record" step the
2026-12-29 follow-up left open. The user didn't remember which specific
person crashes live, so this session built the best substitute: copied
the user's real `~/Documents/Genealogy/jose_luis/Jose_Luis.rmtree`
(31.1MB, 40,111 people, real Spanish-language genealogical data with
heavy non-ASCII — ñ/í/é/ú, multi-word surnames, some records with two
recorded parent-sets, photos, up to 7 media links per person) into the
`/tmp/tequila-rm-repro` headless harness, replacing its tiny one-person
demo copy, and pointed both `RootsMagicUser.xml`'s `LastFilename` and the
`.rmtree`'s own `ConfigTable` (`RecID=1`, a DataRec blob holding an XML
`<Root>` with `<RootPerson>`/`<LastPerson>`) at it so the headless app
opens straight to a real, populated pedigree view with no clicks needed
first.

**Reusable technique worth keeping**: editing `ConfigTable.DataRec`'s
`<RootPerson>`/`<LastPerson>` via a small Python+`sqlite3` script
(regex-replace the digits, since the column is TEXT-affinity XML, not a
real blob) changes which person the pedigree view opens to on launch —
a fast way to script "open to person N" for any `.rmtree` without UI
navigation. And RootsMagic's "Edit" menu (the one labeled `Edit` next to
`Add`/`Tools`/`Lists` under the People header) is a genuine
non-activating popup: opening it needs `--click` on the main window
(`236,100`), but the dropdown itself is a *new, separate* headless
surface that never takes focus, so reading its "Edit person" item needs
`--click-surface` at whatever id a `--dump-frame` dump shows it as. The
dialog it opens, once up, **is** focused/largest, so a plain `--click`
(no explicit surface) correctly lands on its `Close` button. Surface ids
are allocated once and never reused: across repeated open/close cycles
in one process, the Nth menu popup and dialog get strictly increasing
ids (menu `2,4,6,...`, dialog one higher each time: `3,5,7,...` in this
build) — hardcode them per cycle in a scripted click chain, don't assume
`2`/`3` again after a close.

**Important caveat reconfirmed**: the pedigree double-click/menu-open
hit-test bug (the other open item in this file) is real and genuinely
intermittent even in this headless, deterministic-rendering backend —
identical repeated single-click attempts on the `Edit` button opened the
dropdown roughly 2 times in 3, nothing distinguishable about the failing
attempts. Any scripted click chain built on exact surface-id assumptions
is fragile against this: one early miss silently aborts every click
after it (`run.rs`'s click-injection thread `return`s out of the whole
loop on the first click whose target surface never appears, rather than
skipping just that one click) — several otherwise-correct attempts in
this session came back with only one `--click injected` line and a
`--click found no surface` message before the rest of a long chain
silently never ran. Retrying the whole process is the practical
workaround; nothing here attempts to fix the `return`-aborts-everything
behavior itself, since it may be the right behavior for a deterministic
test probe (fail loud) even though it's inconvenient for this kind of
exploratory chaining.

**What was actually tested, successfully, with no crash**: 10 cold
single Edit-Person opens, each a fresh process, across a deliberately
varied set of real records picked for exactly the properties that looked
like plausible triggers going in — the root person (439, "Jose Luis
Muñoz"), a person with 7 media links and a photo that renders ("María
Graciela Muñoz Cuadra"), a person with two separate recorded parent-sets
("Francisco Ortiz de Gaete i Agurto de Escobar", 1610–1669, heavy
accented Spanish text throughout including in place names like "Región
Metropolitana" and "Perú"), and six more chosen for having the most
attached facts or citations in the whole tree. Every one rendered its
full Edit Person dialog correctly (929×635, matching the healthy
baseline size, never the 420×104 access-violation dialog size) with
correct non-ASCII text throughout. Then, specifically targeting the
leading "stale/invalidated interface pointer reused across opens"
hypothesis from the 2026-12-29 crash disassembly, ran 3 separate
processes that each opened and closed Edit Person **three times in a
row** on the same person inside one running process (9 total open/close
cycles) — every cycle completed cleanly, ending back at a plain pedigree
view with no extra surface left open and no sign of the access-violation
dialog.

**This meaningfully extends, not just repeats, the earlier negative
result**: the 2026-12-29 entry's one-person demo tree and single 60-
second idle hold didn't exercise real data or repeated use. This session
used the actual 40k-person tree with the specific kinds of records
(heavy non-ASCII, multiple media, multiple parent-sets) that looked like
the most plausible triggers, *and* repeated open/close cycling, and
still got no crash. That weakens — without eliminating — the pure
"bad interface pointer from one specific earlier call" theory, since
reuse across many cycles didn't surface it either. **Next step here**:
headless scripted clicks and live interactive use on the user's real
desktop clearly differ in some way this session didn't identify — real
compositor/window-manager timing, an interaction never tried here
(scrolling or editing a field inside Edit Person, switching one of its
side tabs, a WebHints/FamilySearch/Ancestry background lookup in flight
at the same time, or simply many more than 3 cycles over a longer real
session) is the most likely remaining explanation. If a future session
gets the user to reproduce it live again, capturing exactly what they
did in the moments right before (not just "Edit Person sometimes
crashes") is now the single most valuable missing piece — this session's
negative results make broad, unstructured headless fuzzing of the same
single-open/close pattern a low-value next step on its own.

## Correction (2026-12-30, later the same session): the D2D bitmap fix below is real but is NOT confirmed to explain the crash — `CreateBitmap` is never called at all for this app's actual photos

Before trusting the "matches the crash" framing this section originally
led with, direct instrumentation (temporary `eprintln!`s in
`d2d_create_bitmap` and `d2d_draw_bitmap`, reverted before committing,
never part of the actual fix commit `c8077ce`) across a cold pedigree
open showing a real person's photo, a successful Edit-Person open on
that same photo-bearing person, and a full combined-trace 3-cycle
open/close stress run (see below) all showed **zero** calls to either
function. RootsMagic 12 does not create its photos through
`ID2D1RenderTarget::CreateBitmap` at all — the leak this section fixes
is real (the code pattern is genuinely wrong, independent of whether
anything hits it) but is very unlikely to be what the disassembled
access-violation crash is actually about, since the array it exhausts is
never populated through normal use.

This should have been checked against `docs/
ROOTSMAGIC12_EDIT_PERSON_RENDERING.md` *before* writing up the bitmap
theory, not after: that document (a separate, earlier, far more thorough
investigation into a different RootsMagic 12 Edit Person rendering bug,
the Facts-grid squashed-text issue memory records as resolved) already
ran an "Exhaustive rendering-path elimination" pass (2026-10-26) with
live tracing enabled for *every* drawing-adjacent API Tequila
implements — classic GDI text, GDI+, Direct2D's high-level text methods,
classic GDI bitmap transfer (`BitBlt`/`StretchDIBits`/
`SetDIBitsToDevice`), `AlphaBlend`, `UpdateLayeredWindow`, D3D9, and
D3D11 beyond small icons — and found **zero calls** on nearly all of
them for this app's real rendered content, with D3D11 activity present
but limited to small icon-sized textures, never anything photo- or
font-atlas-sized. That document's own conclusion: the actual pixel
compositing almost certainly happens inside RootsMagic.exe's own guest
code (very likely an embedded Skia software renderer, per existing code
comments in `graphics.rs`), with only a final composited-frame upload
ever touching a Windows API Tequila can observe. This session's own
fresh instrumentation reached the identical conclusion independently for
the photo-rendering case specifically — strong, mutually-reinforcing
evidence, but also a direct consequence of not having read that document
first.

**Re-ran the same photo-bearing-person scenario with that document's own
proven combined-trace invocation** (`TEQUILA_GDI_TEXT_TRACE`,
`TEQUILA_DWRITE_DRAW_TRACE`, `TEQUILA_GDIPLUS_TRACE`,
`TEQUILA_DWRITE_ALPHA_TRACE`, `TEQUILA_RM12_BITMAP_TRACE`,
`TEQUILA_GRAPHICS_TRACE`, `TEQUILA_D3D9_TEXTURE_TRACE`,
`TEQUILA_RENDER_TIMING`, all `=1` together, now confirmed to work
headless via `--env`, not just `--display linux`) across both a cold
pedigree open and a 3-cycle Edit-Person open/close/reselect/open stress
run (`--click`/`--click-surface` chained, per the technique above):
confirms real, heavy DirectWrite activity (`DWRITE-GLYPH-INDEX-CALL`,
`DWRITE-GLYPH-ANALYSIS`, `DWRITE-ALPHA-DEST`, `DWRITE-DRAWGLYPH` — in
the thousands over 3 cycles) and light D3D11 activity (devices,
contexts, a handful of small textures and buffers, draw calls), but
**no failure, error, or missing-object trace line of any kind** across
either run — meaning none of the real, heavily-exercised DirectWrite
creation calls (including the ones `b0300ac` already hardened) ever hit
their own failure paths in this scripted testing, so the specific
exhaustion/edge-case condition the crash actually needs still has not
been reproduced or identified. **Next step here**: a future session
should use this exact combined-trace invocation (now confirmed to work
headless, not just on the live desktop) during an actual repro attempt,
specifically watching for any non-success HRESULT on `CreateTextFormat`/
`CreateTextLayout`/`CreateGlyphRunAnalysis`/`GetFirstMatchingFont`/
`GetFaceNames` — the real, heavily-called, already-partially-hardened
DirectWrite creation surface — rather than auditing cold, unexercised
code paths like `CreateBitmap` by inspection alone.

## Found and fixed a real, well-evidenced match for the crash's own signature: D2D bitmaps leaked exactly like the already-fixed D3D9 resources, with no defensive output-nulling either

**(Correction above, written later the same session, applies to this whole section: real fix, likely not the cause.)**

Stepped back from more headless black-box fuzzing (diminishing returns per
the section above) to a static audit of `graphics.rs` for the same bug
*shape* the 2026-12-29 disassembly already pinned down: an interface-out
parameter left holding stale data on a failure path, later released
unconditionally by RootsMagic's own Delphi-generated cleanup code. The
`write_null_interface` hardening from commit `b0300ac` covers several
DirectWrite methods (`CreateTextFormat`, `CreateTextLayout`, both
`CreateGlyphRunAnalysis` overloads, `GetFirstMatchingFont`,
`GetFaceNames`) but not `d2d_create_bitmap` (`ID2D1RenderTarget::
CreateBitmap`) — and that function turned out to have the *exact* bug
the D3D9 resource leak (fixed earlier this investigation arc,
`5e1318f`) was already fixed for, never applied here:

- `state.graphics_bitmap_count` only ever `fetch_add`s, never decrements
  — every bitmap ever created in the process's life counts against it
  permanently, live or not.
- `D2D_BITMAP_OBJECTS_OFFSET`'s backing array is a fixed 128-slot range
  (`count >= 128` gives a hard failure), unlike D3D9 resources, which
  reserve real address space per object and so have no such cap.
- Bitmap `AddRef`/`Release` (`bitmap_vtable[1]`/`[2]`) were both the
  shared `add_ref` no-op stub — a real `Release` never happened, so
  nothing was ever eligible to free even if the array did support
  reclaiming.
- Once the 128-bitmap lifetime cap is hit, every later `CreateBitmap`
  call returns `E_OUTOFMEMORY` — and, same as the DirectWrite methods
  before `b0300ac` hardened them, left its output pointer slot
  completely untouched, so a caller's reused stack slot (confirmed common
  enough to matter by `b0300ac`'s own fix) keeps whatever stale value it
  held from an earlier successful call.

This is a materially better match for the disassembled crash than
anything tested empirically this session: it explains "sometimes," "some
people not others" (it depends on cumulative session bitmap count, not
per-person data — exactly why the 19 separate headless probes above,
each a fresh process starting the counter at 0, never reproduced it no
matter which real person or how much repeated open/close cycling), and
RootsMagic's own preferences (`ShowAvatars`/`ShowPictures`/
`BuildThumbnails`, all `true` per the real `Jose_Luis.rmtree`'s
`ConfigTable`) mean ordinary extended browsing of a real 40k-person
tree's thumbnails plausibly burns through 128 cumulative bitmaps well
within one real session, matching "incidental," not immediate.

**Fixed for real**, mirroring `D3d9Resource`'s own refcounting exactly
(including its documented reason for not freeing at refcount zero
immediately — a real app can hold a reference this counter doesn't
capture, so eager freeing risks freeing something still in use):
`D2dBitmap` gained a real `refcount: u32` field; `bitmap_vtable[1]`/`[2]`
are now real `AddRef`/`Release` (`d2d_bitmap_addref`/`d2d_bitmap_release`);
a new `graphics_bitmap_free_slots` (`Mutex<Vec<usize>>` on `ProcessState`)
holds reclaimed object addresses; `d2d_create_bitmap` now checks that
free list before the fixed-size array's counter, and — only once the
counter has been exhausted at least once — calls
`reclaim_unreferenced_d2d_bitmaps` (removes every zero-refcount bitmap
from `graphics_bitmaps` and returns its slot to the free list) before
retrying, the same lazy-reclaim-under-real-pressure timing
`reclaim_unreferenced_d3d9_resources` already uses. Separately, and
independent of the leak fix, `d2d_create_bitmap` now also calls
`write_null_interface` on its output pointer immediately after validating
it, before any other work — so even a genuine, otherwise-unavoidable
`E_OUTOFMEMORY` (the free list legitimately empty) leaves the output
slot correctly null rather than stale, closing the crash's immediate
cause even independent of the leak that was really causing the
exhaustion.

Verified: `cargo build -p tequila-cli` clean (no new warnings beyond the
three pre-existing ones), `cargo test --workspace` (496 passed, 1
ignored, same as baseline), and a live headless smoke test against the
real `Jose_Luis.rmtree` (Edit Person on a person with a photo) still
renders correctly after the change — though see the correction above:
that smoke test's photo does **not** actually exercise `CreateBitmap`.
**Not verified**: this was found by static audit and matched against the
already-disassembled crash signature, not by reproducing the live crash
itself and confirming it stops — the 128-bitmap threshold is plausible
but not confirmed to be what the user's real sessions actually hit.
**Next step here, if the user can reproduce the original crash live
again**: confirm it's actually gone with a build containing this fix. If
it still happens, the bitmap leak was real and worth fixing regardless
but wasn't the (or the only) cause of this specific crash, and the
disassembly's own next step (an isolated single open-and-crash `--trace`
run) is still the right next move.

## A much better-supported exhaustion theory, found via `docs/ROOTSMAGIC12_EDIT_PERSON_RENDERING.md`'s own memory trail: `TEXT_LAYOUT_CAPACITY` (1024, monotonic, already partially hardened)

Following the correction above, `[[rootsmagic-editperson-collapse]]`
(this project's memory of the *already-resolved* Edit Person squashed-
text bug, commit `8276316`) describes the **exact same bug shape** this
whole crash investigation has been chasing, already confirmed real once
in this codebase: `CreateTextFormat`/`CreateTextLayout` used to allocate
a fresh pool slot per call with no reuse, exhausting a small fixed pool
under ordinary repaint volume and returning `E_OUTOFMEMORY` down a path
that (in that bug's case) produced a corrupted `{0,0,0,1}` rect, not a
crash. The fix was interning by key (so identical formats/layouts are
reused) with enlarged caps — `TEXT_FORMAT_CAPACITY = 256`,
`TEXT_LAYOUT_CAPACITY = 1024` — **not** unlimited, and **not** evictable:
`graphics_text_layout_count` (`text_layout_entry` in `graphics.rs`) only
ever `fetch_add`s, exactly like the D2D bitmap counter this session
already found and fixed. Once 1024 distinct `(format, text, max_width,
max_height, ...)` keys have *ever* been created in the process's life,
every later genuinely-new one permanently fails.

**This is the better-evidenced theory**, because unlike `CreateBitmap`,
`CreateTextLayout` is confirmed, heavily, actually called: this session's
own combined-trace runs showed real `DWRITE-GLYPH-ANALYSIS`/
`DWRITE-GLYPH-INDEX-CALL` activity in the thousands. Direct measurement
(temporary `eprintln!` on the cache-miss branch, reverted, never
committed) found a cold pedigree-view load followed by one Edit Person
open consumes roughly 20–30 distinct layout-cache entries for one person
(22 for the root person, 32 for a busier record with two recorded
parent-sets) — **all consumed by the Edit Person dialog's own chrome and
field values** (confirmed separately: the *main pedigree canvas* itself,
including its person boxes and the large photo panel, produces zero
`CreateTextLayout` calls of its own, matching `docs/
ROOTSMAGIC12_EDIT_PERSON_RENDERING.md`'s independent conclusion that the
pedigree's complex custom-drawn content never touches any Tequila-traced
drawing API at all, and is composited inside the guest binary itself,
likely via Skia or OpenGL). At roughly 10-30 new entries per distinct
person whose Edit Person view is opened, 1024 would be exhausted after
somewhere in the range of 35–100 *different* people's Edit Person views
in one continuous session — an entirely ordinary amount of browsing over
a real, extended genealogy session, not an edge case.

**This path is already partially hardened**: `text_layout_entry` already
calls `write_null_interface` on its output before any other work (part
of `b0300ac`, committed before this session), so if this is indeed what
the disassembled crash's "DirectWrite trampoline" was, it may already be
fixed as an unintended side effect of that commit — neither that
session nor this one originally connected `b0300ac`'s hardening to this
specific exhaustion path. **Not fixed**: unlike the D2D bitmap counter,
nothing reclaims text layouts whose text is no longer displayed, so once
a long real session crosses 1024 distinct values, every *new* distinct
string's layout permanently fails from then on — degraded (missing/
stale text for new content) rather than crashing, assuming `b0300ac`'s
hardening is sufficient, but still a real, user-visible regression worth
fixing properly (a `D3d9Resource`/this session's `D2dBitmap`-style real
refcount + lazy reclaim) in its own right, separate from whether it
explains this particular crash.

**Next step here**: rather than more isolated single-process headless
probes (which can never accumulate past a handful of distinct people),
a future session should drive many *genuinely distinct* people through
Edit Person in one continuous process — this session found that
double-clicking a pedigree ancestor box re-centers the whole pedigree on
that person without any database edit (`--click X,Y,2` on a father/
mother box slot), which is a reusable, repeatable way to walk up or
across a large real tree's distinct records purely through scripted
clicks, no per-process DB setup needed — combined with the Edit-menu
open/close chain already established, and `docs/
ROOTSMAGIC12_EDIT_PERSON_RENDERING.md`'s full combined-trace env vars,
specifically watching `graphics_text_layout_count` (or just counting
`CreateTextLayout`/`CreateTextFormat` failure HRESULTs) to confirm
whether 1024 is reachable in practice and, if so, whether it causes a
crash or only degraded text.

## Directly tested TEXT_LAYOUT_CAPACITY exhaustion (artificially lowered) — confirmed no crash, ruling this theory out too

Rather than trying to script dozens of fragile real navigations to reach
1024 (the pedigree double-click re-center technique works, but the
known intermittent click-routing bug aborted the scripted chain after
only 2-3 cycles every time it was tried, each attempt costing minutes),
temporarily set `TEXT_LAYOUT_CAPACITY` to `50` (not committed) to force
real exhaustion within just 2 cycles, using the already-reliable
navigate + Edit-menu + Edit-Person + close chain from the section above
against two different real ancestors (a person and their father).

**Result: no crash.** The run reached `graphics_text_layout_count = 139`
— about 90 calls *past* the artificial 50-entry cap, meaning
`CreateTextLayout` returned `E_OUTOFMEMORY` roughly 90 times during this
one short run — and the final frame shows a completely normal,
fully-legible pedigree view, correctly re-centered on the second
person's father, no missing or corrupted text, no crash dialog, no
panic in the process's own output. `cargo test --workspace` unaffected
(496/1, baseline) after reverting the capacity change.

**This directly confirms `b0300ac`'s `write_null_interface` hardening
on `text_layout_entry` actually works as intended for this exact
exhaustion path** — not just "plausibly sufficient" as the entry above
guessed, but empirically forced to fail ~90 times in a row with no ill
effect. **Revises the conclusion above**: `TEXT_LAYOUT_CAPACITY`
exhaustion, despite being a structurally identical match for the
disassembled crash and a real, reachable condition in ordinary extended
use, is now a *ruled-out* cause for the live crash, not just an
unconfirmed-but-plausible one — the same way the D2D bitmap theory was
ruled out above, but by direct testing rather than by finding the path
is unused. `TEXT_FORMAT_CAPACITY` (256, keyed only by size/weight/style/
stretch — a far smaller, human-bounded key space than full text content,
so far less likely to ever exhaust from real data regardless) was not
separately tested the same way; the risk profile is different enough
that it wasn't judged worth the same artificial-cap experiment this
session.

**Where this leaves the investigation**: both of this session's two
best, independently-derived candidate mechanisms for the Edit Person
access-violation crash (D2D bitmap leak, TextLayout pool exhaustion) are
now eliminated — one because the code path is never actually exercised,
the other because it's exercised and already safely hardened. The
crash's own disassembly (see the original 2026-12-29 entries above) is
still the most solid ground truth available: a Delphi `_IntfClear`-style
helper faulting on a bad interface pointer, reached through one of
Tequila's own DirectWrite trampolines. Given how much of this session
went into confirming negatives, the most promising remaining approach is
no longer "audit more `graphics.rs` call sites by inspection" (two
plausible-by-inspection theories in a row didn't survive contact with
either tracing or direct testing) — it's getting a fresh live crash
sample with `docs/ROOTSMAGIC12_EDIT_PERSON_RENDERING.md`'s full
combined-trace env vars enabled *at the same time* as the crash, to see
which specific traced call, if any, immediately precedes it. If no
traced call precedes it either, that itself would be a significant
finding: it would mean the bad pointer originates somewhere this
session hasn't found a way to observe at all (consistent with that
document's own standing Skia/OpenGL hypothesis for RootsMagic 12's real
compositing path).

## Checked the OpenGL and D3D11-FMX legs of that "standing blind spot" directly — narrower than it looked, and a correction to the framing above

Before chasing a live crash capture (which needs the user's own hands on
a real desktop, not something this session can force), spent a little
more time on the "what actually renders the pedigree canvas/photo"
question, since both legs were cheap to check directly against the real
tree.

**OpenGL: definitively not involved at all.** `TEQUILA_OPENGL_TRACE=1`
on a cold pedigree-with-photo load produces **zero** lines — no context
creation, no `wglGetProcAddress`, nothing. Worth noting while in there:
`wglGetProcAddress` (`opengl.rs`) always returns a null proc to the
guest regardless of whether the real `glXGetProcAddressARB` lookup
succeeds (the real result is only logged, never returned) — a real gap
if this app or a future one ever does try hardware-accelerated OpenGL,
but moot here since RootsMagic 12 (a Windows FireMonkey build) never
calls into `opengl32.dll` at all. FireMonkey's OpenGL backend is a
macOS/Linux-target thing; on Windows it defaults to Direct3D, so this
was the expected outcome once stated plainly, not a surprise.

**D3D11 FMX path: real, but tiny.** `TEQUILA_D3D11_FMX_TRACE=1` on the
same cold load shows exactly 3 real draws, each a 6×27-pixel target, two
triangles/6 indices apiece — consistent with simple icon-sized UI chrome
elements, not pedigree boxes or the photo. Checked one more thing this
session hadn't: whether `D3D11-MAP` (gated by the broader
`TEQUILA_GRAPHICS_TRACE`) ever shows a big enough buffer to be a
pre-rendered full-frame upload masquerading as something else. It does
map one 3,669,960-byte `Buffer` three times — big enough to look
suspicious at first — but it's a vertex buffer, and the only real draws
against it use just 6 indices each; this is FireMonkey allocating a
generously-sized reusable vertex-buffer pool up front, not a hidden
large draw. Nothing in the D3D11 FMX path carries real content.

**Correction to how this was framed above**: `docs/
ROOTSMAGIC12_EDIT_PERSON_RENDERING.md` is not actually silent on this —
it's a much deeper investigation (into a related but distinct symptom,
the Facts-grid squashed-text bug) that already used live GDB breakpoint
probing on Skia's own entry points (`sk4d_paragraph_layout` and others)
successfully, and confirmed Skia genuinely is involved and measures
content correctly. So "Skia renders this, untraceable by Tequila" isn't
an open hypothesis — it's an already-demonstrated fact from that
investigation, reached by *dynamic* breakpoint probing, not static
analysis. What that document's own final "Verification and current
conclusion" section says is still untried, specifically, is **static
disassembly of RootsMagic.exe's own paint/compositing routine in Ghidra
or `objdump`** — never attempted across its entire investigation
history, because no Ghidra install was available. Checked again this
session: still no Ghidra on this machine (`objdump` is available,
project precedent exists for using it directly — see that document's
own access-violation-site work). Standing up Ghidra, or continuing with
raw `objdump`, is a real, substantial, open-ended reverse-engineering
task, not something to start casually; flagging it as the honest state
rather than attempting it speculatively this session.

**The live crash capture itself** still needs the user's own hands on a
real desktop session — this session can't force RootsMagic's
intermittent crash to happen on demand (confirmed again, extensively,
earlier in this file). Ready-to-paste command for next time, using
every diagnostic switch this project has built across both
investigations at once:

```
TEQUILA_GRAPHICS_TRACE=1 TEQUILA_RM12_GLYPH_TRACE=1 TEQUILA_GDI_TEXT_TRACE=1 \
TEQUILA_DWRITE_DRAW_TRACE=1 TEQUILA_GDIPLUS_TRACE=1 TEQUILA_DWRITE_ALPHA_TRACE=1 \
TEQUILA_RM12_BITMAP_TRACE=1 TEQUILA_D3D9_TEXTURE_TRACE=1 TEQUILA_D3D11_FMX_TRACE=1 \
TEQUILA_OPENGL_TRACE=1 \
tequila run --display linux --trace \
  "/home/rodney/.wine/drive_c/Program Files (x86)/RootsMagic 12/RootsMagic.exe" \
  2>~/tequila-traces/edit-person-crash.log
```

**Corrected after actually using this live (see the entry below)**:
originally this said to use `--trace-file` into `/tmp`, reasoning a
single live run would be fine. It wasn't — `/tmp` is a 7.7G tmpfs and a
live interactive session fills it in about two minutes, which killed the
process by exhausting disk, not by reproducing the bug, and produced a
trace with zero real fault events. Use the bounded `--trace` ring buffer
(shown above) instead: fixed-size, dumped once at exit, no disk growth
during the run. If `--trace-file`'s complete, non-sampled record is ever
genuinely wanted, point it at a path with real headroom (not `/tmp`) and
watch its size throughout, not just at the end.

## The "blind spot" is closed: confirmed, live, that sk4d.dll (Skia) draws the pedigree canvas and photo directly

The user pointed out Ghidra is installed (`~/Applications/
ghidra_12.1.4_PUBLIC`, just not on `PATH` — an earlier `find` this
session didn't go deep enough). More importantly, a full prior
decompilation of this exact RootsMagic 12 install already exists at
`~/Documents/ghidra-projects/rootsmagic12/` (`RootsMagic_decompiled.c`,
4.93M lines; `sk4d_decompiled.c`; Ghidra `.gpr` projects for both, plus
`WebView2Loader.dll`/`pdfium.dll`), built by sessions working in the
separate `~/rootsmagic-wine-test` tree on a different bug (see `[[rootsmagic-familysearch-fsid-popup]]`,
`[[rootsmagic-nav-selected-text]]`). That work had already identified
`sk4d.dll` (the Skia4Delphi binding FireMonkey uses for its "FMX.Skia"
canvas backend) as the real content renderer for a *different* symptom,
and already built real, in-tree, reusable tooling for it
(`crates/tequila-runtime/src/behaviors/probe.rs`'s `TEQUILA_PROBE_BP` —
an in-process software-breakpoint probe, since no external debugger can
keep up with this app's threading).

Grepping `RootsMagic_decompiled.c` for `sk4d_` turns up 745 references to
real, named Skia C-API calls (`sk4d_canvas_draw_image`,
`sk4d_canvas_draw_image_rect`, `sk4d_canvas_draw_glyphs`,
`sk4d_canvas_draw_rect`, `sk4d_canvas_clip_rect`, dozens more) — called
*directly* by RootsMagic.exe's own FireMonkey paint dispatch (confirmed
reading the decompiled text-control-draw function, `FUN_140907170`: it
clips via a canvas-interface vtable call, then recurses into each child
control's own paint method through vtable slot `0x90`, exactly a
FireMonkey scene-graph paint traversal, with the "canvas" being whatever
concrete object implements that vtable — never once touching a `D2D`/
`DWrite`/GDI call directly). `crates/tequila-runtime/src/behaviors/
library.rs` and `probe.rs`'s own comments confirm Tequila has zero
special-case handling for `sk4d.dll` — it is loaded and executed as
ordinary guest PE code, like any other DLL, which is exactly why none of
Tequila's traced Win32 APIs ever see this content: there was never a
missing API implementation to find, because the real drawing happens
entirely inside a third-party binary Tequila faithfully runs as guest
code, invisible to any Windows-API-level trace by construction.

**Verified live, directly, not just by reading decompiled source**:
pulled `sk4d_canvas_draw_image_rect`'s real load address
(`0x180003760`, from `sk4d_decompiled.c`'s own address comment — this
module loads at a fixed, deterministic `0x180000000` base under Tequila,
matching the same base seen in an unrelated earlier crash trace) and ran
`TEQUILA_PROBE_BP=0x180003730,0x180003760,0x1800036d0,0x1800038c0`
(`sk4d_canvas_draw_image`, `_image_rect`, `_draw_glyphs`, `_draw_rect`)
against a cold pedigree-with-photo load. `sk4d_canvas_draw_image_rect`
alone hit the 50-sample cap immediately — confirmed, live, not inferred,
that RootsMagic 12 draws the pedigree canvas's images through this exact
Skia call.

**Net effect on this investigation**: there is no further unexplored
mystery about *why* Tequila's traced APIs see none of this content — the
mechanism is fully identified and confirmed, with working tooling
already in the tree to go further (e.g., probing `sk4d_canvas_make_surface`
to find how a finished Skia surface actually reaches the screen, if that
specific question is ever worth chasing for its own sake). It doesn't
bear on the Edit Person access-violation crash this file has mostly been
chasing, since that crash's disassembled site (`0x14001c160`, in
`RootsMagic.exe`, not `sk4d.dll`) is Delphi's own generic interface-
release helper, not a Skia call — but it closes out, with actual
evidence, a question this project has carried as an open hypothesis
across two separate investigations and several months.

## One more headless pass at the Edit Person crash: a real new hardening gap found and fixed, a live probe of the crash site itself came back clean

With the decompile and Ghidra available, tried two more angles before
accepting this needs a live sample.

**Probed the crash site directly, live, across many calls (not just
waiting for it to fault).** `0x14001c160` (the generic `_IntfClear`
helper) takes a pointer-to-the-interface-variable in `rcx`, so the real
released value is `*rcx`, which `TEQUILA_PROBE_BP`'s `rcx@=[...]` field
already dumps. Ran it with a modest cap (80 samples) across a cold
Edit-Person open/close: every value seen was either `0x0` (a legitimate
empty interface, nothing to release) or a plausible-looking
same-process heap/stack address — nothing resembling the previously
disassembled bad values (a literal `0x38`, or a stale `base+0x100`-style
object pointer). Consistent with every other headless attempt this
session: whatever specific precondition produces the bad pointer doesn't
arise in this repro. With 17,747 call sites for this generic helper
across the binary (`grep -c 14001c160 RootsMagic_decompiled.c`),
narrowing the culprit by static inspection alone isn't feasible without
a dynamic signal (a real bad value at a specific site) to anchor on.

**Completed the defensive-hardening sweep this project has been doing
across sessions.** Audited every capacity-limited COM object pool in
`graphics.rs` (the specific bug shape this whole investigation has
chased: a monotonic counter with a hard cap, feeding an output pointer
that isn't nulled on every failure path) rather than just the two this
session already tested. There are exactly four: brushes (128), text
formats (256, interned so not realistically exhaustible), text layouts
(1024, already hardened and now directly load-tested safe), glyph
analyses (16,384, already hardened). **Found a real, previously-missed
gap**: `create_brush` (`ID2D1RenderTarget::CreateSolidColorBrush`,
`target_vtable[8]`) checked `output != 0` but then had two more fallible
steps (`read_color` and the 128-slot capacity check) before ever writing
`output` — exactly the same unguarded-failure-path shape as the two
bugs already fixed this session. Added `write_null_interface` right
after the initial null check, matching the pattern used everywhere else
now. `cargo test --workspace` unchanged (496/1).

**Verified empirically before claiming anything** (the lesson from the
D2D bitmap episode): added a temporary counter print, confirmed
`CreateSolidColorBrush` is never called at all, cold or during an
Edit-Person open/close cycle — same dead-path status as `CreateBitmap`.
Reverted the diagnostic before committing the real fix. So this is a
real, worth-keeping completion of the hardening sweep, not a new theory
for the crash — flagged honestly as such, not oversold.

**Where this leaves things**: every capacity-limited COM pool this
project knows about is now hardened and either load-tested safe
(layouts, bitmaps) or confirmed unused by this app (brushes, bitmaps).
The Edit Person crash itself remains open, unreproduced headlessly
across a genuinely large amount of effort across this and prior
sessions, and the live capture (ready-to-paste command above) backed by
this session's Ghidra/decompile access for a fast stack walk is the
real next step, not more static auditing.

## Live retest, finally: didn't reproduce — but the first attempt was a false alarm worth recording

Prompted by a good question: nothing in this file had actually confirmed
the crash *still happens* since `b0300ac`'s hardening landed the same
evening it was found — every test between then and now was headless,
and headless never reproduced it even before that fix, so a clean
headless run was never real evidence either way. Had the user launch
RootsMagic 12 live and try Edit Person directly, to find out.

**First attempt was a false alarm, not a real repro.** Launched with the
full combined-trace command from above, using `--trace-file` into
`/tmp` as written. The user reported a crash ("it went away"), but the
resulting trace had **zero `EXCEPTION.FAULT` events** anywhere in 9.17
million recorded events, and its last bytes were cut off mid-write,
mid-word, inside a JSON object — not what a real access violation looks
like in this format. `/tmp` is a 7.7G tmpfs; the unbounded trace file
had grown to 4.6GB and filled it during ordinary interactive use in
about two minutes, almost certainly killing the process via a failed
write, not reproducing the bug. **This file's own ready-to-paste command
above is wrong to use for a real interactive session** — `--trace-file`
streams unboundedly and a live session generates far more volume than a
quick headless check does. Corrected for next time: use the bounded
`--trace` ring buffer (`FlightRecorder::new(32_768)`, fixed-size,
dumped once at exit, no disk growth during the run at all) instead, or
if `--trace-file` is ever wanted again for its complete (non-sampled)
record, point it at a path with real headroom, not `/tmp`, and watch its
size.

**Second attempt, with the corrected setup (`--trace`, not
`--trace-file`), did not crash.** The user edited at least one person
successfully and reported "everything seems to be working" after ~2
minutes of live interactive use, stopped by request before exhausting
the intermittent bug's chance of showing up (it was never a guaranteed
repro, just a `--trace-file` instance). **This directly answers the
open question above**: it is not confirmed fixed (one clean session
doesn't prove an intermittent bug is gone), but it is no longer
accurate to describe this as an actively-reproducing, still-open crash
without qualification — the honest state now is *unconfirmed either
way, last known-bad before this session's hardening, clean on the one
live retest since*. A future session (or the user, casually) trying
Edit Person on a few more distinct people with `--trace` running would
either firm up "looks fixed" or finally produce the live sample this
file has wanted all along.

## Started development-plan Phase 18 (Application Installation Model): `tequila install`, a first scoped slice

`TEQUILA_DEVELOPMENT_PLAN_v0.1.md`'s Phase 18 describes `tequila install
Setup.exe` recording an application's files, registry state, COM
registrations and virtual path mappings into Tequila's own logical model,
deduplicated/content-addressed where practical. That's a large, multi-part
feature; implemented a first real, useful, honestly-scoped slice rather
than all of it at once, consistent with the plan's own "do not hand the
complete roadmap to an agent" philosophy.

**What's new**: `tequila install <Setup.exe> [--name NAME] [--display
headless|linux] [--timeout-ms MS]` (`crates/tequila-cli/src/install.rs`)
creates a fresh, Tequila-owned application directory — `$XDG_DATA_HOME/
tequila/apps/<name>/` (or `$HOME/.local/share/...`) — with its own minimal
`drive_c` skeleton (`Program Files`, `Windows/System32`, `ProgramData`,
`users/<host-username>/...`, etc.), **independent of any pre-existing
Wine prefix** for the first time (`run.rs`'s `default_c_drive` only ever
*finds* one; this *creates* one). Writes a small plain-text manifest
(name, installer path, creation time) as the "compatibility metadata"
leaf of the plan's conceptual model. Then runs the installer inside that
directory via the existing `run::run` machinery (`install.rs` builds a
`--drive C=...` argument list and calls it directly — no duplication of
`run.rs`'s own parsing or execution logic at all).

Also added `tequila run --app NAME <path>`: expands to `--drive
C=<apps_root>/NAME/drive_c` before `run.rs` ever sees the arguments
(`install::expand_app_flag`, applied once in `main.rs`), so launching
whatever an install produced doesn't need the long `--drive` path typed
by hand. Five new end-to-end tests
(`crates/tequila-cli/tests/install.rs`, following the existing
`tests/run.rs` pattern of spawning the real binary against a real
MinGW-built fixture) cover: manifest content and skeleton creation, exit
code propagation, name derivation from the installer's filename, refusing
a missing installer, and the full install-then-`--app`-run round trip.
`cargo test --workspace`: 501 passed (up from 496), 1 ignored, no
regressions.

**What this deliberately does not cover, stated plainly rather than
glossed over**: `tequila-registry` has no persistence at all today — every
`tequila run` (install included) starts a fresh, in-memory registry and
discards it on exit. So an installer's HKLM/HKCU writes, file
associations, and COM registrations are lost the moment it exits, exactly
as they already were for a plain `tequila run`; this slice only makes the
*files* durable and named. Giving the registry a durable, per-application
backing store (and content-addressing shared components, and COM
registration tracking) is the much larger remainder of Phase 18, not
attempted here. The manifest format is also deliberately plain `key=value`
text, not the plan's richer structured model — `tequila-cli` has no
serialization dependency today and this didn't need one yet.

Deliberately did *not* add registry persistence to `tequila-registry` in
this pass, even though it's the obvious next piece: that crate's own
header already documents "nothing persists... whether anything needs
that before an application demands it is unknown" as a considered
decision, not an oversight. No application has demanded it yet (see
below), so adding a generic persistence format speculatively would be
exactly the kind of ahead-of-demand work the plan's own philosophy warns
against.

**Tried `tequila install` against the real RootsMagic 12 installer — blocked, and the reason is itself informative.**
`~/rootsmagic-wine-test/RootsMagic-12-Setup.exe` is a real `110M`
installer for the exact version this whole project validates against,
so it was the obvious thing to point the new `install` subcommand at
next, instead of only the synthetic console-fixture test already in
`tests/install.rs`. `tequila inspect` refused it outright: `unsupported
optional header magic: 0x010b (only PE32+ / 0x20b is in scope)`.
`file` confirms why — `RootsMagic-12-Setup.exe` is `PE32 executable ...
Intel i386` (32-bit), while the *installed* `RootsMagic.exe` it produces
is `PE32+ executable ... x86-64` (64-bit, the thing Tequila has run all
along). This is the common installer-wrapper pattern (Inno
Setup/InstallShield stubs are routinely 32-bit even when the payload
they unpack is 64-bit), and it means Tequila's 64-bit-only scope — a
deliberate boundary, not an oversight — quietly makes `tequila install`
unusable against most real-world installers for otherwise fully
64-bit-compatible applications. Worth recording plainly rather than
glossing over: the feature works (proven against a real MinGW-built
64-bit fixture), but the single most relevant real installer in this
project's own corpus can't exercise it. Adding 32-bit PE support to
clear this is a large, separate undertaking with exactly one data point
behind it so far — not attempted here; flagging it for a real decision
rather than deciding it alone.

## `tequila install --adopt`: a workaround for the 32-bit-installer gap, and a real probe that 32-bit execution is mechanically possible

Decided against the two heavier options (dropping 32-bit, or committing
to full PE32 support right away) in favor of a lighter path first:
`tequila install --adopt <existing-app-dir> [--name NAME] [--dest
"Program Files\App Name"]` copies an *already-installed* application's
files — from a real Wine prefix, a manual install, anything — into a
fresh Tequila-owned application directory, without needing to run its
(often 32-bit) installer at all. Verified against the real thing:
adopted `~/.wine/drive_c/Program Files (x86)/RootsMagic 12` as a new
Tequila app, then ran the adopted `RootsMagic.exe` via `tequila run
--app` — it launched and ran cleanly for the full headless test window.
`--dest` is checked against path traversal (`..`, absolute paths)
before anything is copied. Six new tests in `tests/install.rs` cover
the copy, a custom `--dest`, traversal refusal, a missing source
directory, installer+adopt both given (refused), and the full
adopt-then-run-app round trip. `cargo test --workspace`: 507 passed (up
from 501), no regressions.

Separately, since the 32-bit question clearly wasn't going away,
probed the real open question directly instead of guessing: can a
64-bit Tequila process actually execute genuine 32-bit (`PE32`) machine
code natively, the way real Windows's own WoW64 does (switching the
CPU into 32-bit compatibility mode via a far jump, not emulating
instructions), without `modify_ldt` or any special privilege? Built a
small, throwaway C harness (not part of the repo) that does exactly
that: a far return into Linux's existing, always-present `0x23`
(32-bit code segment) selector, real 32-bit machine code execution,
then a far jump back to `0x33` (64-bit). **It works** on this machine,
confirmed by a marker value round-tripping correctly. The one wrinkle:
DS/ES must be explicitly set to a flat selector (`0x2b`) before
entering 32-bit code and restored to null before resuming normal
64-bit glibc code, or the return path faults. This retires the biggest
unknown in whether Tequila could ever support 32-bit applications
without becoming a CPU emulator or recreating WOW64's architecture (the
development plan's constitution rejects WOW64 as an architecture, but
only marks 32-bit support itself "out of scope *initially*" — revisit,
not forbidden). Not yet started as real Tequila code: this was a
feasibility probe only, kept out of the repository. If pursued, the
concrete pieces are a `tequila-abi`-style crate wrapping this verified
transition, a PE32 parser in `tequila-pe` (the 32-bit-only relocation
types it needs are already implemented in `tequila-loader`, just
unreachable since PE32 is rejected at parse time today), low-4GB guest
memory placement, and — the largest piece — a parallel stdcall/4-byte
calling-convention adapter layer for Win32, which the constitution's
"behavioral metadata, not separate environments" principle argues for
sharing against the existing 64-bit `behaviors/*.rs` logic rather than
duplicating wholesale.

## `tequila-abi32`: the CPU-mode transition, as real, tested code (not a throwaway probe)

Turned the feasibility probe above into a permanent crate,
`crates/tequila-abi32`, the first concrete piece of the 32-bit scoping
plan. One public function, `call32(eip, esp32) -> u32`: switches the
current thread into real 32-bit (compatibility) CPU mode, starts guest
code at `eip` with `esp32` as its stack, and returns once that code
reaches an internal exit point by an ordinary near `ret` — the same
mechanism real 64-bit Windows's own WoW64 uses (`wow64cpu.dll`'s
"Heaven's Gate" far-jump trick), not an emulator and not `modify_ldt`.

Design notes worth keeping in mind for whoever builds on this next:
- **Two-hop exit trampoline** (`trampoline.rs`): a far jump executed
  *while in 32-bit mode* can only encode a 32-bit target offset, so
  there's no way to jump directly from 32-bit code back to an arbitrary
  (possibly-high) 64-bit Rust address. One `MAP_32BIT` page holds two
  hand-written instructions: a direct far jump (low → low, valid in
  32-bit mode) into a second instruction that, now back in 64-bit mode,
  does an ordinary 64-bit indirect jump through a memory slot — which
  *can* reach anywhere. The slot is overwritten with the real resume
  address fresh on every call.
- **`r8`-`r15` are the only registers safe to carry state across a
  32-bit excursion.** 32-bit (compatibility-mode) code cannot address or
  even encode `r8`-`r15` at all — no REX prefix exists in that mode — so
  they're guaranteed to survive untouched no matter what the guest does
  to `eax`/`ebx`/`ecx`/`edx`/`esi`/`edi`/`ebp`/`esp`. The original design
  tried to save the real host `RSP` and `DS`/`ES` on the stack via `rbp`;
  that's unsound, because 32-bit code is free to clobber `EBP` (every
  32-bit calling convention uses it as its own frame pointer) — and
  since writing a 32-bit sub-register zero-extends into the full 64-bit
  register even in compatibility mode, a guest's `mov ebp, ...` silently
  destroys the saved host `RBP` too. Switched to `r8`/`r9`/`r10`
  (caller-saved, so nothing to restore for the Rust caller either) once
  this was understood, before it was ever relied on.
- **One real, flagged limitation, not silently left as a bug**: the
  trampoline page is shared process-wide with a single resume slot, so
  two threads calling `call32` at once would race on it. `call32`
  serializes every call with a process-wide mutex rather than ship that
  race — correct, but means only one 32-bit call runs at a time
  regardless of guest thread count. A trampoline page per host thread
  would remove that ceiling; not done here, since nothing yet calls this
  from more than one thread.
- GAS's Intel-syntax mode (which is what `std::arch::global_asm!` uses
  by default, confirmed by checking: no `.intel_syntax` directive exists
  anywhere in `tequila-abi`'s own `asm.rs` either, so Rust's own default
  must already be Intel) wants the mnemonic `retfq` for a 64-bit-operand
  far return, not `lretq` (which is what works in AT&T-syntax GCC inline
  asm, used in the throwaway C probe this crate replaces) — confirmed by
  hand with `as`/`objdump` before trusting it in committed code.

Four tests in `tequila-abi32/src/tests.rs` exercise real, hand-assembled
32-bit machine code: a constant return, a real memory write through a
32-bit absolute address, a counted loop with a backward conditional
branch (proving sustained execution, not just straight-line code), and
— the regression test for the one real bug found during the original
probe — several calls interleaved with ordinary `Vec`/`format!` work, to
catch `DS`/`ES` restoration breaking again. All four pass under debug
and release builds, serially and under the default parallel test
runner. `cargo test --workspace`: 511 passed (up from 507), no
regressions. `cargo clippy -p tequila-abi32`: clean.

Not done yet, deliberately: nothing calls this from `tequila-runtime`
or `tequila-loader` — it is exactly what it says, the transition alone,
waiting on a PE32 loader and a 32-bit calling-convention layer to be
useful for anything beyond its own tests.

## `tequila-pe` learns PE32: the second piece of real 32-bit support

Added `PeImage32`, the PE32 (32-bit) counterpart of the existing PE32+
`PeImage`, plus two real fixtures to test it against
(`tests/pe32/entry_const32.exe`, `entry_imports32.exe`, built with
`i686-w64-mingw32-gcc` via the new `tools/build-pe32-fixtures.sh`).

Kept deliberately additive rather than a refactor of the existing PE32+
path, so the heavily-tested 64-bit parser is completely untouched:
- `OptionalHeader32` (`optional.rs`) is a wholly separate struct and
  parser from `OptionalHeader64`, not a width parameter on it — PE32's
  layout genuinely differs byte-for-byte past `BaseOfCode` (an extra
  `BaseOfData` field PE32+ lacks, and `ImageBase`/stack/heap
  reserve-commit fields are 4 bytes instead of 8), so every field after
  that point sits at a different fixed offset between the two, not just
  a different width at the same offset.
- Import parsing (`imports.rs`) needed real new logic only for thunk
  width: 4-byte thunks in PE32 vs. 8 in PE32+, with the ordinal-flag top
  bit at position 31 vs. 63. `parse_imports`/`parse_delay_imports` kept
  their exact existing signatures (PE32+, unchanged); new
  `parse_imports32`/`parse_delay_imports32` share the same underlying
  thunk-walking code with the width threaded through, rather than a
  second copy of it.
- Everything RVA-based needed no new code at all and is reused as-is:
  the DOS/COFF headers, the section table, base relocations (the
  32-bit-only relocation types `tequila-loader` already implements but
  couldn't reach), exports, resources, TLS, and the exception table — an
  RVA means the same thing regardless of pointer width.

One real wrinkle found while building the fixtures, not in the parser
itself: `objdump -p`'s 32-bit import listing is laid out with runs of
spaces where the existing PE32+ fixture script's `awk` oracle-extractor
expects tabs — on this machine's binutils, that regex doesn't actually
match the PE32+ fixtures either (checked by hand), so the checked-in
`.imports` oracle files for `tests/pe/` must have been generated by an
older binutils that formatted it differently; not fixed here, since it's
pre-existing and the oracle files on disk are still correct against
whatever version actually built them. `build-pe32-fixtures.sh` uses its
own corrected pattern so the new oracle files are right. Confirmed the
new script's rebuild is byte-identical
(`sha256sum tests/pe32/*.exe` before/after a rebuild).

5 new tests in `tequila-pe/src/tests.rs`' `pe32` module: parses a real
PE32 image and rejects it as PE32+ and vice versa, section table/entry
point sanity, imports agreeing with `objdump -p` (4-byte-thunk stride
confirmed explicitly, not just that names matched), and the same
truncate-and-corrupt-everywhere hardening sweep the PE32+ import parser
already had. `cargo test --workspace`: 516 passed (up from 511).
`cargo clippy --workspace`: no new warnings.

Still not done: nothing calls `PeImage32` from a loader yet — no 32-bit
guest memory layout, no relocation application, no linking it to
`tequila-abi32`'s `call32`. That remaining loader-and-calling-convention
work is the same large piece described above, now with two of its three
named prerequisites (the CPU transition, the PE32 parser) actually
built.

## `tequila-loader32`: load a real PE32 image, relocate it, run it for real

The third piece, and the one that actually connects the other two: a
minimal loader that parses a PE32 image with `PeImage32`, maps it into
fresh low (under-4-GiB) memory via `tequila-abi32`'s `MAP_32BIT`
allocator (not `tequila-host`/`tequila-memory` — neither has a way to
demand memory under a hard address ceiling, and retrofitting that
through the whole host abstraction is a separate, bigger decision this
slice doesn't make), applies base relocations against a raw byte slice
in its own ~20 lines rather than reusing `tequila-loader`'s
`HostMemory`-generic `apply_relocations` (there is no `MappedRegion` to
hand it here), and runs the entry point via `tequila_abi32::call32`.
`tequila_abi32::mmap32bit`/`mprotect32` went from `pub(crate)` to `pub`,
plus a new `mmap32bit_at(hint, ...)` (an `mmap` *hint*, never
`MAP_FIXED`) and `munmap32`, so this loader didn't need to reinvent
low-memory allocation.

Real result: `tests/pe32/entry_const32.exe` loads, runs in genuine
32-bit CPU mode, and returns `0xC0DEC0DE` — the first real 32-bit
Windows code Tequila has ever executed end to end (parse → map →
relocate → CPU-mode transition → result), even though almost nothing
around it (imports, TLS, exceptions, per-section protection) exists
yet.

Two real things found while testing this, not just assumed:
- **The `ImageBase` hint is usually honored.** `mmap(addr=hint,
  MAP_32BIT)` without `MAP_FIXED` reliably gets the literal requested
  address when it's free — checked by hand with a small C probe before
  relying on it — which matters because `entry_const32.exe` carries
  *zero* base relocations (its one function never takes an address of
  anything), so it can only run at exactly its preferred base; anywhere
  else, this loader correctly refuses it, the same way real Windows
  would refuse an unrelocatable image it can't place.
- **Running genuinely malformed guest code can crash the host process,
  not return an `Err`.** A file truncated just past its headers can
  still parse as structurally valid (good `SizeOfImage`, entry point in
  range) while its actual code bytes were never copied in, left as the
  zero-fill a fresh mapping starts with; executing that zero-filled
  "code" (real 32-bit instructions, just not the ones the file
  intended) dereferenced a garbage address and raised a genuine SIGSEGV,
  not a Rust panic, in testing. Real Windows has the identical property
  for a truncated PE; the gap here is that nothing turns that fault into
  a graceful error the way SEH (or a future `tequila-host`-level fault
  handler) would — the same "exceptions: not yet" gap already named for
  this loader, not a new one. Documented plainly in the module doc and
  on `load_and_run`'s own Safety section, and the test that used to
  assert truncation "never panics" was itself wrong (a crash isn't a
  panic) — narrowed to only the truncation lengths that really are
  caught before anything is mapped or run.

Also found, and fixed rather than left flaky: two of this crate's own
tests calling `load_and_run` concurrently (`cargo test`'s default) can
race for that same zero-relocation image's one usable address, so
whichever loses legitimately fails — purely an artifact of several
tests in one process contending for one shared low-memory resource, not
a reflection of real Tequila use (one process loads one image).
Serialized with a test-only mutex; confirmed stable across 15
consecutive runs under the default parallel test runner, after first
reproducing the flake without it.

4 tests, `cargo test --workspace`: 520 passed (up from 516). `cargo
clippy --workspace`: no new warnings.

Not done, deliberately, same list as before minus the loader itself:
import binding, TLS, exceptions, resources, per-section protection
(everything stays RWX today), and the 32-bit stdcall calling-convention
layer that would make imports meaningful even if resolved. Those remain
the real remaining work.

## `Gate`: the dual of `call32` — 32-bit guest code calling back into Rust

`call32` lets 64-bit host code run 32-bit guest code. Binding a real
Win32 import needs the opposite direction too: 32-bit guest code
calling an ordinary stdcall `call` through a function-pointer slot
(exactly like calling a real DLL export), running arbitrary 64-bit Rust
in response, and resuming 32-bit execution with a real return value —
without the guest ever knowing it wasn't a real function. `Gate`
(`tequila-abi32/src/gate.rs`) is that primitive: `Gate::new(n_args,
handler)` registers a `Box<dyn Fn(&[u32]) -> u32 + Send + Sync>` and
returns a `u32` entry address; writing that address into a guest-visible
function-pointer slot (an IAT entry, for instance) makes calling it run
`handler` with the guest's own stdcall arguments and see its return
value in `EAX`, as if a real function had returned.

Mechanism: each `Gate` gets its own two-hop stub page (reusing
`build_two_hop_stub()`, extracted from the code `call32`'s own
singleton trampoline already used) whose resume slot points at a tiny
per-gate landing pad (`mov r11d, gate_id` then an absolute jump to a
single shared `tequila_gate_glue` function, since a relative jump
can't reliably reach it from an arbitrary low page). The far jump
leaves `RSP` as the guest's own `ESP` and `R8` holding the *host's*
real `RSP` from when the outermost `call32` began — reusable as a safe
stack for calling real Rust. The glue switches to it, calls
`tequila_gate_dispatch` (reads the guest's stdcall arguments straight
out of guest memory — no translation needed, guest and host share one
address space — looks up the registered closure, calls it, computes
the popped `ESP`), and resumes 32-bit mode not by writing a far-return
frame into *guest* memory (which could overlap memory the guest's own
caller is still using) but by far-returning to a single shared
`resume32_addr()` stub with the real target `EIP`/`ESP` passed through
registers instead.

Two real bugs found by writing adversarial tests, not by inspection,
both in the hand-written `global_asm!` glue:

- **EAX/ESP conflation.** The first `resume32_addr` stub (`mov esp,
  eax; jmp ecx`) used `EAX` to carry the new `ESP`, but the glue had
  just loaded the real stdcall *result* into `EAX` for the guest to
  see — the stub's own `mov` destroyed it before the guest ever ran
  again. Every gate call "worked" but returned garbage that, in hex,
  was obviously a stray address. Fixed by moving the new-`ESP` payload
  to `EDX`, leaving `EAX` solely for the result.
- **Callee-saved registers not preserved — twice over.** Real x86
  stdcall/cdecl guarantees a callee preserves `EBX`/`EBP`/`EDI`/`ESI`;
  the glue used `EDI`/`ESI` as Rust-call argument registers and `EBX`
  as scratch without saving the guest's originals first, silently
  corrupting them. A 5-register-wide smoke test didn't happen to touch
  those registers and passed; a new 500-iteration stress test using
  `ESI` as a loop counter hung forever. Fixed by push/pop-ing all four
  around the part that needs scratch, and adding a register-by-register
  regression test pinning each one down individually. The *second*
  instance of the same class of bug was subtler and release-mode-only:
  a first fix used `R12`-`R15` as free scratch inside the glue,
  reasoning that since nothing calls this function through an ordinary
  `call` the compiler could see, SysV's callee-saved rules for those
  registers didn't apply. They do — once "the function" actually meant
  is `tequila_call32` itself, which Rust *does* call ordinarily at the
  outer `call32()` site, and whose ABI contract promises `R12`-`R15`
  survive the whole call, gate dispatch or not. A debug build never
  keeps a live value in them across that call, so this was invisible
  there; a release build's optimizer does, and a guest import calling a
  gate corrupted whatever was live, reliably segfaulting a later test
  only in `--release`. Fixed by routing every value that must survive
  the Rust call through `EAX`/`ECX`/`EDX`/`R11` and a few bytes of the
  borrowed host stack instead, touching `R12`-`R15` nowhere at all.

A third, unrelated thing surfaced by the same release-mode testing
pass, not a `Gate` bug: this machine's available `MAP_32BIT` address
space is small and layout-sensitive enough (observed directly — a few
dozen kilobytes in some release builds, over a gigabyte in others, on
the same machine) that 11 tests' worth of never-freed 4 KiB pages were
occasionally enough to exhaust it (`cargo test`'s default harness runs
every test in one process, so leaks really do accumulate across them).
Fixed with a `#[cfg(test)]`-only `Cleanup` guard (`trampoline.rs`) that
frees everything a test allocated once it's declared and the test
ends — not a production concern, since real Tequila usage wouldn't
allocate anywhere near this volume of throwaway low pages.

7 new tests in `tequila-abi32` (argument order, zero arguments,
multiple distinct gates in one run, 500 sequential calls without
drift, explicit callee-saved-register preservation, and real Rust
closure state mutation via `Arc<AtomicU32>` across the round trip), all
11 of that crate's tests confirmed passing repeatedly in both debug and
release, serial and parallel. `cargo test --workspace`: 527 passed (up
from 520). `cargo clippy --workspace`: no new warnings.

Not done: `Gate` itself has no caller yet — wiring it into
`tequila-loader32` (or a future import-binding layer) so a real Win32
import like `ExitProcess` or `GetVersion` can be bound to actual
Tequila behavior is the whole motivation for building it, and is the
next piece.

## Wiring `Gate` into `tequila-loader32`: real import binding

`Gate` now has a caller. `tequila-loader32` gets a new `Imports` table
(`bind(module, function, arity, handler)`) and
`load_and_run_with_imports(data, &imports)`: after relocations, a new
`bind_imports` walks `image.imports()` (already fully parsed by
`tequila-pe`'s PE32 import support) and, for every function the table
has a handler for, creates a `Gate` and writes its entry address
straight into the image's own IAT slot (`ImportedFunction::iat_rva`,
already resolved per-function regardless of 32- vs 64-bit thunk width).
An import the table has no handler for — including any ordinal-only
import, not yet supported by name resolution here — is
`LoadError::UnresolvedImport` rather than a silently garbage IAT slot;
real Windows refuses to load such an image too. `load_and_run` itself
is now a thin wrapper calling this with an empty table, so an image
that imports anything at all still fails to load exactly as before.

Proven real, not just plumbed: `entry_imports32.exe` (an existing
fixture, built from `entry_imports32.c`'s `ExitProcess(3); return 0;`)
loads, its one `KERNEL32.dll::ExitProcess` import resolves to a `Gate`
bound to a Rust closure, the guest's real `call [iat_slot]` instruction
reaches that closure with the real argument (`3`, captured and
asserted), and 32-bit execution resumes correctly afterward, reaching
the guest's own `return 0` — `call32` returns `0`, matching the
disassembly (`call [0x403030]` then `mov eax,0; ret`). A second test
confirms the same image with an *empty* `Imports` table fails to load
with `UnresolvedImport` rather than running with garbage.

Not a real `ExitProcess` yet, deliberately: `Gate` always resumes
32-bit execution with a return value, the same contract as a real
function returning — there is no way yet to make an import actually
*stop* the guest the way `ExitProcess` really would (unlike
`tequila-abi`'s 64-bit import layer, which has `ImportCall::request_exit`
precisely for this). That needs its own mechanism on top of `Gate`,
not yet built, and is the natural next piece once more than one real
import needs binding.

Found and fixed a real, independent bug while adding the first test
that makes `load_and_run` fail *after* already allocating the image's
mapping (every previous error path failed before any `mmap32bit_at`
call): nothing freed that mapping on an error exit, only on success,
so a rejected image leaked its mapping at its own preferred base —
silently breaking every later test or load that asked for the same
address. Fixed with a small `Mapping32` RAII guard (frees on drop,
success or error alike) wrapping both the image and stack mappings,
replacing the two explicit `munmap32` calls that only ran on the
happy path. This bug predates this change (the relocation-failure path
had the identical gap) but was never exercised by a test until
`UnresolvedImport` added the first error path a real fixture could
reach after allocation.

6 tests in `tequila-loader32` (up from 4), confirmed passing
repeatedly in debug and release, serial and parallel. `cargo test
--workspace`: 529 passed (up from 527). `cargo clippy --workspace`: no
new warnings.

## `GateOutcome::Exit`: making `ExitProcess` actually stop the guest

The thing the previous piece named as not done: `Gate`'s handler now
returns a `GateOutcome` — `Return(u32)` (unchanged behavior) or
`Exit(u32)`, which abandons the guest entirely rather than resuming it,
and makes the *outermost* `call32` this gate was reached from return
`code` directly. `tequila-loader32`'s `Imports::bind` still takes a
plain `Fn(&[u32]) -> u32` for the common case (always `Return`); a new
`Imports::bind_with_outcome` is for the rare import, like
`ExitProcess`, that really does mean "stop," not "return."

Mechanism, once the earlier pieces already in place made it
surprisingly small: `tequila_call32`'s own exit continuation (label
`2:` in `asm.rs`) is reached, on an ordinary guest return, by a plain
64-bit `jmp` through the trampoline's resume slot — not a `retfq`, so
it doesn't care how it got there, only that `EAX` holds the result and
`R8`/`R9`/`R10` still hold the host's own `RSP`/`DS`/`ES` (exactly the
invariant the gate glue already maintains for an ordinary resume). So
`Exit` only has to read the resume slot's own *contents* — the address
of that label, a fixed code address, always valid while any gate is
reachable at all, since that's only possible from inside an active
`call32` — and jump there directly instead of far-returning into
32-bit mode: no mode switch, no new trampoline page, nothing from
`trampoline.rs` had to change at all. The three existing out-pointers
between `tequila_gate_dispatch` and the glue carry either meaning
(resume target, or the exit address's two halves), told apart by
whether the resume-address slot comes back zero — a value
`resume32_addr()` never legitimately is.

Proven two ways: `tequila-abi32` gets two new tests — one gate that
exits (the guest's own code after the call, including its final `ret`,
must never run, checked with a deliberately huge "bonus" the guest
would add if it incorrectly resumed) and one where an *earlier*,
ordinarily-resumed gate call in the same run doesn't disturb a later
`Exit`. `tequila-loader32` gets `entry_imports32.exe`'s `ExitProcess`
bound both ways side by side: with `bind`, `entry()`'s own `return 0`
still runs (demonstrating the contrast, not a regression); with
`bind_with_outcome` and `Exit`, the host sees the real exit code `3`
directly, and `return 0` never executes at all — real `ExitProcess`
semantics, for the first time.

13 tests in `tequila-abi32` (up from 11), 7 in `tequila-loader32` (up
from 6), confirmed passing repeatedly in debug and release, serial and
parallel — including the release-mode-only R12-R15 hazard class of bug
the last piece found, specifically rechecked here since this change
touches the same hand-written glue. `cargo test --workspace`: 532
passed (up from 529). `cargo clippy --workspace`: no new warnings.

Not done: only `ExitProcess` is exercised; `ExitThread`,
`TerminateProcess`, `abort`, and the general "a handler decides whether
a 32-bit excursion resumes or not" case are all the same mechanism now
available, just not yet called by anything.

## `Imports::bind_standard_exits`: `ExitThread` and `TerminateProcess` too

`tequila-loader32` gets `Imports::bind_standard_exits()`, binding
`KERNEL32.dll`'s three real, pure-OS termination imports to their real
`GateOutcome::Exit` semantics in one call: `ExitProcess(code)`,
`TerminateProcess(_, code)`, `ExitThread(code)`. `TerminateProcess`'s
exit code is its *second* argument (`args[1]`), not its first — easy
to get backwards, since every other one of these takes the code as
its only or first argument; a dedicated fixture below exists
specifically to catch that mistake, not just assume the same code path
that worked for `ExitProcess` generalizes correctly.

`ExitThread` really only stops the calling thread on real Windows,
leaving the rest of the process running; this loader runs exactly one
guest thread with nothing else to leave running, so ending it is
indistinguishable from ending the process here — the same
simplification `TerminateProcess`'s first argument (a process handle,
always treated as "the current process") already makes, since there is
no other process for it to mean.

Deliberately not included: CRT-level termination (`exit`, `_exit`,
`abort`, `quick_exit`). Real Windows binds those through the C
runtime, which this loader does not implement at all — no CRT
startup, no `atexit` chain — so claiming to bind them correctly here
would overstate what actually exists; they wait for real CRT support,
not just a few more `Gate`s.

Two new fixtures, built the same way as `entry_imports32.exe`:
`entry_exitthread32.exe` (`ExitThread(5)`) and
`entry_terminateprocess32.exe` (`TerminateProcess(pseudo_handle, 7)`),
each with its own real IAT slot a loader that only happened to wire up
`ExitProcess` correctly couldn't pass by accident. One test loads all
three fixtures through a single `bind_standard_exits()` table and
checks each one's real exit code lands correctly — `7` from
`TerminateProcess`'s second argument confirms the argument-position
bug named above isn't present.

8 tests in `tequila-loader32` (up from 7), confirmed passing repeatedly
in debug and release, serial and parallel. `cargo test --workspace`:
533 passed (up from 532). `cargo clippy --workspace`: no new warnings.

Not done, same as before: CRT-level termination, and everything else
this loader still lacks (TLS, exceptions, resources, per-section
protection, every non-termination import).

## Per-section memory protection: no more blanket RWX

`tequila-loader32` locks each section down to its own real declared
protection (`apply_section_protections`, called once every write this
loader itself needs to make — section data, relocations, import
binding — is done): `.text` ends up read+execute, not writable;
`.rdata`/`.idata`/`.reloc` end up read-only. Before this, the entire
image stayed read/write/execute for its whole life, meaning a bug
(or hostile code) writing into `.text` or executing out of `.data`
would have gone unnoticed; now the kernel itself refuses either,
exactly as real Windows would.

A section's characteristics map to `PROT_READ`/`WRITE`/`EXEC` through
the three bits that matter (`IMAGE_SCN_MEM_READ`/`_WRITE`/`_EXECUTE`);
a section declaring none of them (malformed or just unusual) falls
back to read-only rather than mapping something unreachable. Rounded
out to whole pages, since `mprotect` grants no finer control — correct
as long as `SectionAlignment` is at least a page, true of every
real-world PE seen so far; two sections sharing a page because of an
unusually small `SectionAlignment` would get whichever one's
protection was applied last for that shared page, a known, accepted
imprecision, documented rather than silently wrong. The header region
and any gap past the last section stay at the mapping's original
read/write/execute permissions — real Windows locks those down too;
this loader does not yet.

Proven against real, kernel-enforced ground truth, not just "this
crate's own `mprotect` call returned success": a new test reads
`/proc/self/maps` after loading `entry_imports32.exe` (through a
test-only `load_without_running`, which stops right after protections
are applied instead of running the entry point and freeing the
mapping) and checks the actual reported permissions of `.text` and
`.idata`, found by name from the same parse this loader itself does,
not hard-coded addresses. Checked the test can actually fail, not just
pass vacuously, by temporarily disabling the protection call and
confirming it caught the regression before restoring it.

9 tests in `tequila-loader32` (up from 8), confirmed passing repeatedly
in debug and release, serial and parallel. `cargo test --workspace`:
534 passed (up from 533). `cargo clippy --workspace`: no new warnings.

Not done, same as before: TLS, exceptions, resources, CRT-level
termination, header-region protection, and every non-termination
import.

## Finishing per-section protection: the header and the trailing gap

The two remaining gaps the last piece named are closed.
`apply_section_protections` now also locks `SizeOfHeaders` bytes at
the start of the image to read-only (matching real Windows: the
header is data a loader or debugger might read, never code the guest
should run or data it should modify), and any gap between the
furthest a section actually reaches and `SizeOfImage` — padding the
file declares but no section claims — to read-only too. Both are
applied with the same page-rounding and "later call wins a shared
page" reasoning already in place for sections, with the header applied
*first* so a section whose own first page happens to overlap it still
ends up with its own, correct protection taking precedence; the
trailing gap's start is computed from every section's own rounded-up
extent, so it can never claim a page a section's own call already
covered.

Proven for the header the same way as the sections themselves: the
existing `/proc/self/maps` test now also checks address `base + 0`
(cleanly inside the header's own page in `entry_imports32.exe`, which
doesn't overlap `.text`) comes back read-only, and — the same
discipline as before — confirmed the assertion can actually fail by
temporarily disabling just that `mprotect` call. The trailing-gap case
is *not* exercised by a dedicated fixture: real compiler output always
makes `SizeOfImage` exactly match its sections' own extent, so a real
gap is an unusual, essentially adversarial-input case, not something
`i686-w64-mingw32-gcc` will ever produce — building a fixture for it
would mean hand-crafting PE bytes rather than compiling real code, for
a defensive measure covered by the same formula (and the same
confidence) as the header case already is.

Same 9 tests in `tequila-loader32` (one extended, not a new one),
confirmed passing repeatedly in debug and release, serial and
parallel. `cargo test --workspace`: 534 passed, unchanged. `cargo
clippy --workspace`: no new warnings.

Not done: TLS, exceptions, resources, CRT-level termination, and
every non-termination import — per-section (and now header/padding)
memory protection is complete for what this loader actually does.

## The first ordinary import: GetCurrentProcessId

Every import bound so far ended the guest (`ExitProcess`,
`TerminateProcess`, `ExitThread`) — proving `GateOutcome::Exit`
against real fixtures, but never the ordinary, far more common case:
a real Win32 function the guest calls and gets a real answer back
from, then keeps running. `Imports::bind_standard_process_info()`
binds `KERNEL32.dll`'s `GetCurrentProcessId` (zero arguments) to
`std::process::id()` — the real host process id, not a value made up
for the test. This loader runs the guest directly on the host
process, with no process of its own, so the two ids being the same
number isn't a simplification specific to this function; it's the
same identity the loader's whole design already has.

Proven with a new fixture, `entry_getcurrentprocessid32.exe`
(`return GetCurrentProcessId();`), whose real IAT call and IAT slot
`objdump -d`/`-p` confirm match what the loader itself expects, and a
test asserting the guest's result equals `std::process::id()` read
from the same test process — checked against real ground truth, not
an arbitrary expected value, the same discipline as every fixture
before it. Confirmed non-vacuous by temporarily rigging the binding to
return a wrong, fixed number and watching the assertion fail before
restoring it.

10 tests in `tequila-loader32` (was 9), all passing repeatedly across
debug/release, serial/parallel. `cargo test --workspace`: 535 passed
(was 534). `cargo clippy --workspace`: no new warnings.

Not done, same as before: TLS, exceptions, resources, CRT-level
termination, and every other real Win32 import — `GetCurrentProcessId`
is the first of many, not the last.

## The first stateful import pair: SetLastError/GetLastError

Every import bound so far was stateless between calls: an exit code
is only ever used once, and `GetCurrentProcessId` never changes.
`SetLastError`/`GetLastError` are the first pair where one import's
whole job is to affect what a *different* import returns later.
`Imports::bind_standard_last_error()` binds both `KERNEL32.dll`
functions to one shared `u32` cell (an `Arc<AtomicU32>`, cloned once
per binding, starting at `0` — real Windows's own starting value),
so a guest's `SetLastError(x)` really does change what its own later
`GetLastError()` call sees.

The cell is scoped to the `Imports` table itself, not to any one
loaded image: two images loaded through the *same* table would share
it, which the new method's doc calls out explicitly rather than
leaving implicit — call `bind_standard_last_error()` again on a fresh
`Imports::new()` for independent state. `SetLastError` resumes with
`0` in `EAX`; real Windows declares it `void`, so no caller ever reads
that value, making `0` an arbitrary but harmless choice, not a claim
about a real return value.

Proven with a new fixture, `entry_lasterror32.exe`
(`SetLastError(42); return GetLastError();`), where the fixture's
`.imports` and disassembly confirm both real IAT slots are called in
order with the right argument. Confirmed non-vacuous the same way as
before: temporarily split the one shared cell into two independent
ones, watched the assertion fail (`0`, not `42`), then restored it.

11 tests in `tequila-loader32` (was 10), all passing repeatedly across
debug/release, serial/parallel. `cargo test --workspace`: 536 passed
(was 535). `cargo clippy --workspace`: no new warnings.

Not done, same as before: TLS, exceptions, resources, CRT-level
termination, and every other real Win32 import.

## GetCurrentThreadId, and an honest look at what's left

Added alongside `GetCurrentProcessId` in
`Imports::bind_standard_process_info()`: `GetCurrentThreadId`, bound
to the real OS thread id (`gettid()`, via a plain `extern "C"`
declaration - glibc 2.30+'s own wrapper, already linked into any
`std` binary, so no new dependency), checked in its own test against
`gettid()` read from the same test thread. A different IAT slot and a
different real value than `GetCurrentProcessId`, proven with its own
fixture (`entry_getcurrentthreadid32.exe`) so a loader that only
wired up one of the pair correctly couldn't pass by accident, and
sanity-checked the usual way: rigged to a wrong fixed value, watched
the assertion fail (and incidentally confirmed the test harness's own
process id and thread id really do differ), then restored.

12 tests in `tequila-loader32` (was 11), all passing repeatedly across
debug/release, serial/parallel. `cargo test --workspace`: 537 passed
(was 536). `cargo clippy --workspace`: no new warnings.

Looked honestly at the rest of the open list before touching it
further, rather than rushing pieces that don't fit this crate's own
established verification discipline:

- **TLS**: `tequila-pe` already parses the TLS directory
  (`tls_directory()`, shared with the PE32+ path) - the real gap is
  that *using* it on real Windows means a working `FS`-based TEB, and
  this loader has no TEB and no `FS` segment setup at all. Building
  that means a new GDT/LDT entry (or `set_thread_area`) for the
  guest's 32-bit `FS` selector, save/restore of it around every
  `call32` the same way `DS`/`ES` already are, and a fake TEB layout
  - new, non-trivial `tequila-abi32`-level infrastructure, not a
    loader-level tweak, and risky to get subtly wrong (a bad restore
    corrupts the *host* thread's own `FS`-based TLS, which Rust's
    runtime itself depends on). Deserves its own careful session, the
    same way `Gate`/`GateOutcome::Exit` got one.
- **Exceptions**: the real gap isn't SEH's call-frame semantics so
  much as the foundation under it - today, a guest that faults
  (an invalid memory access, an illegal instruction) crashes the
  *host* process outright, mid-`call32`. Catching that safely while
  the CPU is in 32-bit compatibility mode (signal delivery, `DS`/`ES`
  restoration, where the handler itself runs) is real kernel-interaction
  work with a wide blast radius if done carelessly - also its own
  session, not a one-line addition.
- **Resources**: same story as TLS - `tequila-pe` already parses
  `.rsrc` for both PE32 and PE32+. Nothing in this loader *consumes*
  them yet, but there is also nothing here that would (no window, no
  GDI, no dialogs) - parsing was never the missing piece.
- **CRT-level termination**: still blocked on there being no CRT
  runtime at all for 32-bit guests (no startup, no `atexit` chain);
  unchanged from every earlier note on this.
- **Wiring into `tequila run`**: looked at `tequila-cli`'s real `run`
  command - it drives the mature 64-bit stack end to end (window,
  GDI, D3D9/DirectWrite, RootsMagic-specific patches). Bolting
  `tequila-loader32` onto it directly would be deeply premature: this
  loader has no runtime behind it at all yet, just a bare import
  table. This needs a real design conversation about what a 32-bit
  `tequila run` path should even look like, not a quick patch.

Everything above is deliberately left alone rather than attempted
under time pressure; the next well-scoped loader-level piece is more
real Win32 imports, following the same pattern as every one bound so
far.

## GetStdHandle/WriteFile: a guest can finally print something real

Every import bound so far only ever touched its own stack arguments.
`GetStdHandle`/`WriteFile` (`Imports::bind_standard_console_output`)
are the first pair that reach into the guest's own memory: legitimate
here because this loader's guest shares this *same* process's address
space (no separate guest memory to translate a pointer into - the
module doc's own safety note already says so), so a 32-bit guest
pointer in a stack argument is already a valid host pointer, usable
directly. `GetStdHandle` hands back `1`/`2` for
`STD_OUTPUT_HANDLE`/`STD_ERROR_HANDLE` (chosen to equal the real Unix
fd numbers `WriteFile` then writes to - an honest implementation
detail, not an attempt to fake a real Windows handle's own opaque
value) and `INVALID_HANDLE_VALUE` for anything else (`STD_INPUT_HANDLE`
included, since nothing here implements `ReadFile`). `WriteFile` reads
`nNumberOfBytesToWrite` bytes starting at the guest's `lpBuffer`, hands
them to a real `write(2)`, stores the real count at
`lpNumberOfBytesWritten` when given, and resumes with `TRUE`/`FALSE`
matching whether `write(2)` itself succeeded.

Proven about as end-to-end as a test can: a new fixture,
`entry_writefile32.exe`, calls `GetStdHandle`/`WriteFile` for real and
returns the real byte count `WriteFile` reported back. Its test
redirects this process's own real fd 1 to a pipe (an RAII guard
restores it afterward, panic-unwind included - the same discipline as
`Mapping32` elsewhere in this crate, since leaving the real test
process's stdout pointed at a dead pipe forever is exactly the kind of
leak that guard exists to prevent) and reads back what landed there.

Getting this reliable under parallel test execution took a real fix,
not just the first idea: libtest's own "test ... ok" per-test status
lines are written straight to the real stdout too, outside any lock
this test can take, so they can land in the *same* pipe - including,
sometimes, *before* the guest's own message, which a single bounded
`read()` could come back with exclusively, missing the real payload
entirely. Fixed by draining the pipe in a loop to EOF (safe to do:
nothing holds its write end open anymore by the time this reads) and
checking the whole captured text for the guest's message, rather than
expecting one read to return it exactly - caught by running the suite
in a loop before trusting it (it failed intermittently several times
in a row), confirmed fixed with 20 further parallel runs with no
failures, then confirmed the test still catches a real break by
temporarily truncating the real write to zero bytes and watching the
assertion fail before restoring it.

13 tests in `tequila-loader32` (was 12), all passing repeatedly across
debug/release, serial/parallel (20 extra parallel runs beyond the
usual sweep, given this one's own history of flakiness).
`cargo test --workspace`: 538 passed (was 537). `cargo clippy
--workspace`: no new warnings.

Not done, same as before: TLS, exceptions, resources, CRT-level
termination, and every other real Win32 import.

## GetTickCount: the first value that changes on its own

Every import bound so far changed only when the guest itself did
something to make it change (an exit code; `SetLastError`). `GetTickCount`
(`Imports::bind_standard_tick_count`) is the first whose *correct*
value changes on its own, with real wall-clock time, whether the
guest does anything or not: bound to `std::time::Instant::now()`,
read once as an epoch when the method is called and again on every
`GetTickCount` call. Real Windows counts milliseconds since the
system itself booted; this loader has no boot to count from, so it
counts from whenever `bind_standard_tick_count()` was called instead
- the same honest substitution `GetCurrentProcessId`/
`GetCurrentThreadId` already make, not a simplification specific to
time. Wraps at the same `u32` boundary real `GetTickCount` famously
does (roughly 49.7 days); `GetTickCount64` is not bound, since no
fixture needs it.

Proven with a new fixture and a real sandwich-bound test rather than
an exact-value check, since the correct value is inherently
unpredictable: read `Instant::now()` as `before`, bind and run the
guest, read `Instant::now()` as `after`, and assert the guest's
result (in milliseconds) falls in `[0, (after - before)]` - a bound
that must hold for any correct implementation, real wall-clock
jitter included. Confirmed non-vacuous the usual way: rigged the
binding to return a fixed, absurdly large value and watched the
assertion fail with the real numbers in its message, then restored
it.

14 tests in `tequila-loader32` (was 13), all passing repeatedly
across debug/release, serial/parallel. `cargo test --workspace`: 539
passed (was 538). `cargo clippy --workspace`: no new warnings.

Not done, same as before: TLS, exceptions, resources, CRT-level
termination, and every other real Win32 import.

## TLS, part one: a real, usable FS for 32-bit guest code

The `tequila-abi32` piece of TLS - `call32_with_fs32`, the sibling of
`call32` that also gives the guest a real, usable `FS` segment for
the call's duration. This is purely the CPU-transition primitive;
the loader-level piece (parsing a PE32 TLS directory, building a
fake TEB, wiring `_tls_index`) is still not started.

Getting `FS` working at all took real empirical research, not
assumption from documentation, done with throwaway probes before any
crate code was written: `set_thread_area` returns `ENOSYS` on this
64-bit kernel (confirmed via a Python/ctypes probe); `modify_ldt`
still works (confirmed via `strace`, exact decoded `user_desc`
fields matching intent); loading an LDT-based selector into `FS`
succeeds, but the very next *compiled* instruction that touches `fs:`
- even an ordinary helper function's own stack-protector canary check
- reads through a now-dangling pointer and crashes, since the host's
own 64-bit code depends on `FS`'s hidden base pointing at its real
per-thread TLS block. Reproduced directly with a probe before writing
any production code. `wrfsbase`/`rdfsbase` (needing `FSGSBASE`, see
`fsgsbase_available`) save/restore the host's real value with one
instruction each, no syscall - the only way to keep the "guest FS is
live" window to pure hand-written assembly with zero compiled-code
calls inside it, the hard constraint the crash above established.

That constraint turned out to reach further than the CPU-transition
function itself. A gate call - a guest import calling back into real
Rust - runs `tequila_gate_dispatch`, compiled code, so it needs the
*host's* `FS` for the length of that call, then the *guest's* `FS`
again to resume 32-bit execution: `tequila_gate_glue`, shared by
every gate call regardless of which outer function started the
excursion, had to become FS-aware too, gated on a new, always-valid
`R15` convention (`0` = no switching needed, read but never written,
so the existing, proven `tequila_call32` keeps working bit-for-bit
once a guest never touches a gate during an FS-aware call) - and
`tequila_call32` itself needed one small, careful addition (zeroing
R15 at entry) to establish that sentinel, the only change to already-
shipped code this required.

Two further, real crashes - not predicted, found by running the new
code - shaped the final register discipline, both documented in
`asm.rs`'s own comments at the point they apply:

1. Pushing a saved register *before* capturing the host RSP into R8
   shifts what R8 captures by a non-16-byte amount, misaligning the
   stack `tequila_gate_glue` later builds a `call` on top of - a
   crash inside `Vec`'s own allocator, two frames away from the real
   cause. Fixed by always shifting RSP by an even number of 8-byte
   pushes before capturing R8 (padding with `sub rsp, 8` where there
   is only one register to save).
2. Even with alignment fixed, saving at a fixed offset *below* R8 -
   `[r8 - 8]`, `[r8 - 16]` - collides with `tequila_gate_glue`'s own
   use of "everything below R8" as free scratch for its internal
   Rust call: the very first gate call during the guest's run
   silently overwrote the saved value before this function's own
   restore ever read it back. Fixed by saving *above* R8 instead
   (`[r8]`, `[r8 + 8]`), landing R8 exactly at the saved value instead
   of past it, so gate_glue's scratch (strictly below R8) can never
   reach it.

Proven with four new tests in `tequila-abi32` (17, was 13): a guest
reading its own `fs:[0]`; the host's own FS_BASE and ordinary
Rust/heap state surviving several `call32_with_fs32` calls in a row;
`FS` surviving a round trip through a nested gate call (the test that
caught both crashes above); and `FS_BASE` restored correctly even
through `GateOutcome::Exit`'s abandon-and-jump path, which skips the
ordinary-return code entirely. All four confirmed real: rigged the
installed LDT selector to a flat host selector instead and watched
`fs_survives_a_round_trip_through_a_gate_call` crash immediately
(rather than merely fail), then restored it. Verified repeatedly
across debug and release, serial and parallel (the two crashes above
were release-only and parallel-only respectively, as the existing
`tequila_gate_glue` comment on `R12-R15` already warned this whole
class of bug tends to be) - 30+ clean runs with no failures after the
fixes. `cargo test --workspace`: still 539 (no new workspace-level
tests yet, this is `tequila-abi32`-internal). `cargo clippy -p
tequila-abi32 --all-targets`: no issues.

Not done: the loader32-level TLS directory/TEB/`_tls_index` work;
exceptions, resources, CRT-level termination, and every other real
Win32 import.

## TLS, part two: a real TEB and a real linker-produced TLS directory

The loader32-level half of TLS, finishing what part one started.
`tequila-loader32::build_tls_teb` parses an image's TLS directory (via
a `tequila-pe` fix below), and if present builds this loader's own
honest-subset TEB — `ExceptionList` (`0xFFFFFFFF`, no SEH chain),
`StackBase`/`StackLimit` (the real guest stack's own bounds), `Self`,
and `ThreadLocalStoragePointer` (`fs:[0x2C]`) filled in because they
are cheap and correct to; the PEB pointer, `LastErrorValue` (a
*different* storage from `SetLastError`/`GetLastError`'s own, worth
flagging since compiled code that reads `fs:[0x34]` directly would
notice), and more left zero, same honest-gap discipline as everywhere
else here — plus a per-image TLS data block (the directory's own raw
template, copied into a fresh mapping, zero-fill appended) and the
one-entry "TLS pointer array" real Windows's own `fs:[0x2C]`-based
indirection always goes through, even with only one module to index.
`_tls_index` (always `0`, since this loader never has a second module)
is written into the image's own memory, exactly where compiled guest
code reads it from. The guest then runs through
`tequila_abi32::call32_with_fs32` instead of plain `call32`, with `FS`
pointing at the new TEB for its whole run.

Real work, found along the way rather than assumed: `PeImage32::
tls_directory` was calling the PE32+ TLS parser directly -
`IMAGE_TLS_DIRECTORY64`'s 40-byte, all-`u64` layout, not
`IMAGE_TLS_DIRECTORY32`'s genuinely different 24-byte, all-`u32`
layout - reading every field at the wrong offset (or outright
rejecting a real 24-byte directory on the 40-byte size check). Fixed
in `tequila-pe` with a real `TlsDirectory32`/`parse_tls32`, its own
test, and a confirmed regression (rigged the old behavior back
temporarily, watched the directory fail to parse at all, restored it).

Proving the loader-level work end to end needed a real fixture with a
real TLS directory, and that took real investigation too: this
project's `i686-w64-mingw32-gcc` toolchain cannot produce one at all
under the `-nostdlib`/`-ffreestanding` build every other PE32 fixture
here uses - confirmed directly with throwaway probes before writing
any fixture: `__declspec(thread)` is silently dropped with a compiler
warning, and GNU `__thread` compiles but pulls in
`__emutls_get_address`, emulated-TLS runtime support nothing here
links against. The fix was to stop asking the C compiler for TLS at
all and use the real mechanism CRT startup code itself relies on
directly: a symbol named `_tls_used` pointing at a hand-written
`IMAGE_TLS_DIRECTORY32`, which the real `i686-w64-mingw32-ld` backend
recognizes and uses to populate the optional header's own TLS data
directory entry - confirmed with a probe, including that the
directory's own three address fields each get a real
`IMAGE_REL_BASED_HIGHLOW` relocation entry in `.reloc`, so this
loader's existing, already-proven relocation code fixes them up
correctly with zero TLS-specific relocation handling needed.
`tests/pe32/entry_tls32.s` is that fixture's real source (hand
-assembled, not compiled), rebuilt through `tools/build-pe32-fixtures.sh`
(extended to assemble+link `.s` fixtures as well as compile `.c`
ones); `tequila-pe`'s own TLS32 parser test uses a separate,
hand-built synthetic image instead, following the exact precedent the
existing PE32+ TLS test already set for the same reason.

Two new `tequila-loader32` tests (16, was 14): the fixture's real
compiled access pattern for `return ++tls_counter;` under
`__declspec(thread)` (`fs:[0x2C]` -> array -> `_tls_index` -> this
module's own TLS block, incremented and written back) resuming with
the real incremented value; and the same image run three times in a
row, proving the TLS block is fresh per load rather than shared or
persisted. The fixture poisons its own `_tls_index` to `0xFFFFFFFF`
in its raw `.data`, so a loader that forgot to write it would be
caught immediately (a segfault, not a quiet wrong answer) rather than
coincidentally reading a real `0` left over from somewhere else.
Confirmed real: corrupted the index-write to a wrong value and
watched the fixture crash, then restored it. `tequila-pe` gained one
new test (its TLS32 parser's own), `tequila-loader32` gained two
(this section's own); `cargo test --workspace` passes everything,
verified repeatedly across debug/release and serial/parallel. `cargo
clippy`: no new warnings in any file this touched.

An image that declares TLS on a host without `FSGSBASE`
(`fsgsbase_available()` false) is `LoadError::TlsRequiresFsgsbase`,
not a silent run with no real `FS` segment.

## TLS, part three: actually invoking the callbacks

`AddressOfCallBacks` was parsed from the start but never invoked.
`run_tls_callbacks` now reads the real, null-terminated array of
32-bit function pointers it points at (each entry already relocated,
since by the time it's read back from mapped memory the linker's own
`.reloc` entries for the array have already been applied — unlike the
TLS directory's own fields, which this loader reads from the
*original* file bytes and adjusts with `+delta` by hand) and calls
each one, in order, before `entry()` ever runs: real
`DLL_PROCESS_ATTACH` (`1`) stdcall semantics
(`callback(DllHandle, Reason, Reserved)`, `DllHandle` the image's own
base, `Reserved` always `0`) — the only lifecycle event this loader
ever has reason to report, since it never unloads an image or starts
a second thread. A corrupt or hostile array that never reaches a null
entry is `LoadError::Malformed` after 64 entries, not an unbounded
loop. `entry_tlscallback32.s` is the proof: a real callback, invoked
through `i686-w64-mingw32-ld`'s real `_tls_used`/callback-array
convention, that uses its own `FS`-based TLS access to write
`(Reason << 8 | Reserved)` into the module's own TLS block before
`entry()` reads it back — pins down the *exact* argument values
passed, not just that something ran before `entry()`.

Found the hard way, not by inspection: a callback's three stdcall
arguments belong *above* its own return-address slot on the guest
stack - at `esp32` and up - but `esp32` itself (`entry()`'s own stack
top) is a mapping's *exclusive* upper bound, one byte past its last
real, mapped byte. `entry()` never touches memory there since it
takes no arguments, so this had gone unnoticed; invoking a callback
*at* that same `esp32` wrote its first argument one byte past the
mapping's end - a real SIGSEGV, reproduced and diagnosed with `gdb`
(caught the faulting `mov %edx,(%rcx)` directly, confirmed `%rcx` was
exactly the mapping's one-past-the-end address), fixed by running the
callback at `esp32 - 16` instead, real headroom below the true top.
Confirmed real: reverted to calling at the unmodified `esp32` and
watched the fixture crash again, then restored the fix.

`tequila-loader32`'s own test count: 18 (was 16). `cargo test
--workspace`, debug and release, parallel and `--test-threads=1`,
5+ repetitions each: all green. `cargo clippy`: no new warnings in
any file this touched.

Not done: TLS callback invocation only ever reports
`DLL_PROCESS_ATTACH` (no `DLL_PROCESS_DETACH` at exit, no thread
events - this loader has no process-detach moment or second thread to
report one for); exceptions, resources, CRT-level termination, and
every other real Win32 import.

## SEH, part one: surviving a guest's own hardware fault

Before this, a 32-bit guest's own bug - a null write, a bad jump - was
a real `SIGSEGV` delivered to *this process*, which killed it: one
guest mistake took the whole host down, tests included. That's the
gap this closes, deliberately not yet the bigger one (real `fs:[0]`
structured exception handling, walking the guest's own chain and
calling its handler) - this is "the host survives," not yet "the
guest can catch it," staged the same way TLS was.

`tequila_abi32::call32_catching_faults` is `call32` with a signal
handler (`fault32.rs`, new) behind it: on `SIGSEGV`/`SIGBUS`/`SIGFPE`/
`SIGILL`, it checks `CS` is still `0x23` - a reliable test, since
nothing else in this process ever sets it - builds a `FaultFrame32`
from the guest's own register state at the fault (the low 32 bits of
each host GPR, already exactly the guest's real registers under
compat-mode's own zero-extension), and redirects straight to
`trampoline::exit32_addr()`: the *same* stub a guest's own `ret`
already reaches on a normal return. No new assembly at all - that
stub is pure control transfer (a far jump, then an indirect jump
through the resume slot) with no register dependency of its own, so
retargeting `RIP` there from the signal handler is the entire fix.
`tequila-loader32` wires this into `entry()`'s own call site (the
no-TLS path only, see below) and surfaces a caught fault as a new
`LoadError::GuestFault`, not a crash.

Found the hard way *why* the obvious-looking alternative ("just leave
`RIP` where it was and let it keep going") is wrong, not guessed:
tried it first, and the fixture hung instead of crashing - a null
write re-faults on the *exact same instruction* forever, since
nothing about the fault ever changes if `RIP` doesn't move. Confirmed
with `gdb`/a kill, then fixed by redirecting to `exit32_addr()` for
real.

**Scoped out on purpose, not yet done:** a fault during an FS-based
(`call32_with_fs32`/TLS) excursion is still left exactly as fatal as
before. `fault32.rs`'s own module doc explains why: this handler is
ordinary compiled Rust, and Rust's own thread-local machinery reaches
through `FS` the same way the host's own code always does - if `FS`
still pointed at a guest TEB when this ran, the first such access
(even one this handler's own prologue might make) would read through
a dangling pointer, the exact hazard `tequila_gate_glue` already
fixes for a *synchronous* gate call by flipping `FS` back in
hand-written assembly before any compiled Rust runs. Doing that
safely from an *asynchronous* signal handler needs more care than
this first pass gives it, so `call32_with_fs32` now sets a new
`IN_FS_EXCURSION` flag for its own duration, and the handler declines
(chains to whatever was there before, i.e. the old, fatal behavior)
whenever it's set. Also not done: no dedicated alternate signal
stack (delivered on the guest's own, so a near-exhausted guest stack
could still lose this race), and `SIGTRAP` is not caught.

Proof fixture: `entry_fault32.s`, `entry()` = a deliberate null-pointer
write. `tequila-abi32` gained 3 new tests (20 total, was 17):
real `AccessViolation` survival, ordinary code still returning
normally through the same entry point, and the guest stack still
usable for a second, unrelated call right after a caught fault.
`tequila-loader32` gained 1 (18 total, was 17). `cargo test
--workspace`, debug and release, 5+ repetitions each: all green,
546 total. `cargo clippy`: no new warnings in any file this touched.

Not done (at the point part one landed): real guest-visible SEH
(`fs:[0]` chain walking, calling the guest's own handler); fault-
catching during an FS/TLS excursion; resources; CRT-level
termination; and every other real Win32 import.

## SEH, part two: catching a fault during a TLS excursion too

Part one's own fault handler declined whenever `IN_FS_EXCURSION` was
set, because the handler is ordinary compiled Rust, and Rust's own
thread-local machinery reaches through `FS` the same way the host's
own code always does - exactly the hazard `tequila_gate_glue` already
solves for a *synchronous* gate call, by flipping `FS` back in hand-
written assembly before any compiled Rust runs at all. Part two gives
the *asynchronous* fault handler that same guarantee, the same way:
`tequila_fault32_entry` (new, in `asm.rs`) is the *real* signal entry
point now - hand-written, not compiled, registered with `sigaction`
directly - and it checks `IN_FS_EXCURSION` itself (a plain byte read,
nothing that touches `FS`) before a single Rust instruction runs; if
set, it restores `FS_BASE` to the host's own real value (from
`TEQUILA_HOST_FS_BASE`, which `tequila_call32_with_fs` now stashes
the moment it reads it for its own, synchronous restore - nothing
extra to compute) and only *then* tail-jumps (`jmp`, not `call` - no
return address pushed, so the kernel's own restorer is still exactly
where the kernel left it) into the ordinary compiled Rust dispatcher
that used to be the whole handler. `tequila-abi32` gained a second
entry point, `call32_with_fs32_catching_faults`, alongside the
existing `call32_catching_faults`; `tequila-loader32` now uses it for
*both* `entry()` and TLS callback invocation, so `LoadError::
GuestFault` covers every guest fault this loader can reach, TLS or
not.

Found the hard way that this really was load-bearing, not redundant
caution: disabled just the new FS fixup (left the rest of the
trampoline alone) and watched a real `SIGSEGV` come back - inside the
fault handler's own compiled Rust, reading through the dangling `FS`
pointer the fixup exists to prevent - then restored it and re-ran
clean.

Proof fixture: `entry_tlsfault32.s` - `entry_tls32.s`'s own real TLS
directory, with `entry_fault32.s`'s deliberate null-pointer write in
place of its real body, so the same fault now runs through
`call32_with_fs32_catching_faults`, not the no-TLS path
`entry_fault32.s` already covered. `tequila-abi32`: 22 tests (was 20).
`tequila-loader32`: 19 (was 18). `cargo test --workspace`: 554 total,
debug and release, 5+ repetitions each, serial and parallel: all
green. `cargo clippy`: no new warnings in any file this touched.

Not done (at the point part two landed): real guest-visible SEH
(`fs:[0]` chain walking, calling the guest's own handler,
`EXCEPTION_RECORD`/`CONTEXT` construction, `EXCEPTION_CONTINUE_
EXECUTION` support - this is still "the host survives," not "the
guest can catch it"); no dedicated alternate signal stack; `SIGTRAP`
not caught; resources; CRT-level termination; and every other real
Win32 import.

## SEH, part three: the guest's own handler gets a real chance

Part three makes `tequila-loader32` actually ask the guest: on a
caught fault, `dispatch_seh` now walks `fs:[0]`'s own
`EXCEPTION_REGISTRATION_RECORD` chain - the exact real mechanism a
`push handler; push fs:[0]; mov fs:[0], esp` installs, nothing
synthetic - building a real `EXCEPTION_RECORD` and a real (honest-
subset) `CONTEXT` from the caught `FaultFrame32`, and calling each
handler in turn with the same cdecl convention real Windows itself
uses: `handler(ExceptionRecord*, EstablisherFrame, ContextRecord*,
DispatcherContext)`, reading `EXCEPTION_DISPOSITION` back out of
`EAX`. A handler returning `ExceptionContinueSearch` (1) means "not
mine" - the walk continues to `Next`. The chain ending (or running
implausibly long - `MAX_SEH_CHAIN_LENGTH`, same discipline as
`MAX_TLS_CALLBACKS`) still means `LoadError::GuestFault`, but now
that means "the guest's own handlers were asked, and none claimed
it," not "nothing was ever asked" (what every fault meant before this
landed). A handler returning anything else -
`ExceptionContinueExecution` included - gets a new, distinct error,
`LoadError::GuestExceptionResumeNotYetSupported`: a handler *did*
claim the fault and asked to resume, but actually resuming a guest's
full register state needs a new CPU-transition primitive this loader
does not have yet (symmetric with, but distinct from,
`call32_with_fs32`'s own "start a fresh call" one) - ending the run
this way, honestly, rather than silently treating "asked to continue"
as "never asked" or quietly hanging.

This needed one prerequisite refactor first: `fs:[0]` only means
anything if every guest gets a real TEB, not just TLS-using ones, so
`build_tls_teb` became `build_teb` - it now builds this loader's own
honest-subset TEB (`ExceptionList`, `StackBase`/`StackLimit`, `Self`)
for *every* image unconditionally, with the TLS-specific data block
and pointer array staying conditional on an actual TLS directory.
`load_and_run_with_imports` now always runs through
`call32_with_fs32_catching_faults`, never the plain, TEB-less
`call32_catching_faults`, except in the one case a host cannot
provide a real `FS` at all (`!fsgsbase_available()`) and the image
has no TLS directory either - the same graceful, backward-compatible
fallback the pre-refactor code already had, kept rather than ripped
out, so every existing test still passes unchanged on such a host.

Found the hard way that the handler-call's own scratch stack space
was wrong: writing its 4 cdecl arguments at `stack_top - ARG_SLACK` -
exactly where `run_tls_callbacks` safely writes its own, since
nothing has touched the stack yet at that point - silently clobbered
the guest's *own* `fs:[0]` chain records the moment they were shallow
(installed close to the top of the stack, as the test fixture does):
a real, observed corruption - `Next`/`Handler` fields read back as
addresses that were never real code - not a theoretical risk. Fixed
by computing the handler-call's scratch space below `fault.esp` (the
guest's real stack pointer at the moment it faulted) instead of below
`stack_top`: always free, the same real convention hardware interrupt
delivery itself relies on - pushing exception data onto the *current*
stack, below whatever is already live there. Confirmed by deliberately
reverting to the broken placement and watching the test fail with the
exact same class of corrupted-chain symptom, then restoring the fix.

Proof fixture: `entry_seh32.s` - no TLS directory at all (proving
`build_teb`'s "every image" promise means something), installs two
real SEH frames, then faults. `handler1` (the chain's head)
unconditionally declines. `handler2` (`Next`, and the chain's last
frame) inspects its own real `EXCEPTION_RECORD*` argument - only
returns `ExceptionContinueExecution` if `ExceptionCode` really is
`STATUS_ACCESS_VIOLATION` and `ExceptionInformation[1]` really is the
faulting address `0` - so reaching
`LoadError::GuestExceptionResumeNotYetSupported` is only possible if
both handlers actually ran, in the right order, with real data; wrong
or missing data makes `handler2` decline too, which - since it is the
last frame - ends the walk as `LoadError::GuestFault` instead, a
visibly different, test-distinguishable result.
`tequila-loader32` gained 1 test (20, was 19). `cargo test
--workspace`, debug and release, repeated, serial and parallel: all
green. `cargo clippy`: no new warnings in any file this touched.

Not done: `ExceptionContinueExecution` - a handler that claims the
fault and asks the guest to actually resume - since that needs a new
"resume with a handler-modified full register state" CPU-transition
primitive (`tequila_resume32_with_context`, design sketched but not
yet built or tested - restoring every GPR from a context struct,
EFLAGS via `popfq` before a far return straight to the guest's own
`eip`/`esp`, no synthetic return address planted, building the far-
return frame on the host's own stack rather than guest memory this
time, since there's no fresh call to set up); no two-pass `__finally`
unwind semantics (only one handler walk, no stack unwinding); no
dedicated alternate signal stack; `SIGTRAP` not caught; resources;
CRT-level termination; and every other real Win32 import.

## SEH, part four: `ExceptionContinueExecution` actually resumes the guest

Part four builds the primitive part three deferred:
`tequila_resume32_with_context` (`tequila-abi32/src/asm.rs`), a real
mid-function CPU resume - every GPR restored from a `GuestContext32`
(the ten `u32` fields a resume actually needs: `eax, ebx, ecx, edx,
esi, edi, ebp, eip, esp, eflags`), EFLAGS via `push`/`popfq` before
the far return (`retfq` itself never touches it), and the far-return
frame built on the *guest's own stack* (`context.esp - 16`) rather
than a synthetic location - no "fresh call" return value to plant,
unlike `tequila_call32_with_fs`. `fault32::resume32_with_fs32_
catching_faults` and `tls32::resume32_with_context` wrap it the same
way the existing `call32_with_fs32` pair does. `tequila-loader32`'s
`dispatch_seh` now actually acts on `EXCEPTION_CONTINUE_EXECUTION`
(0): reads the real, possibly handler-modified `CONTEXT` back out of
the same scratch page, builds a `GuestContext32` from it, and calls
the new primitive - recursing back into itself on a second fault,
bounded by a small `MAX_RESUME_ATTEMPTS` (8, deliberately much
smaller than the chain-walk's own `MAX_SEH_CHAIN_LENGTH`, see below
for why). `LoadError::GuestExceptionResumeNotYetSupported` is gone -
resuming is no longer "not yet supported."

Three real, independent bugs, found the hard way, in order:

1. **`wrfsbase` using the wrong register.** At the resume's own
   restore label, `r12` was reloaded from the stack *before*
   `wrfsbase r12` ran, so it wrote back the *caller's* leftover `r12`
   instead of the real host `FS_BASE` this function had captured
   earlier - exactly the bug class `tequila_call32_with_fs`'s own doc
   already warned about, reintroduced in the new function by getting
   the two lines' order backwards. Symptom: an immediate, uncaught
   `SIGSEGV` with `FS_BASE` reading back as `0xffffffff`. `gdb -batch`
   live-attach does not work in this sandbox at all (`cannot get
   thread info`, threads permanently "running") - diagnosed instead
   via `strace -f -e trace=none` (showed the fault's own `si_addr`)
   plus `ulimit -c unlimited` + `coredumpctl info`/`coredumpctl gdb`
   for a full symbolized backtrace without live ptrace, a technique
   that worked well and is worth remembering for next time this
   sandbox's ptrace restriction bites. Confirmed by reverting the
   fix and reproducing the exact same crash, then restoring it.
2. **A test fixture that forgot to unwind its own SEH frame.** The
   new round-trip fixture (`entry_sehresume32.s`) resumes with `Esp`
   unchanged from fault time, with its own two pushed dwords (the
   installed `EXCEPTION_REGISTRATION_RECORD`) still sitting above it
   - a plain `ret` popped one of *those*, not the real return address,
   landing execution in whatever garbage the old `fs:[0]` chain-head
   value pointed at. Not a loader bug at all - real SEH-aware code is
   expected to unwind its own installed frames (`pop fs:[0]; add esp,
   4`) before returning normally, same as it would on real Windows;
   the fixture simply hadn't done it. Found by checking `ecx`/`edx`
   individually (each came back correct on its own) before realizing
   the *combined* check's own `ret` was the problem, not the restored
   registers.
3. **`RBX` clobbered with no save/restore, release builds only.** The
   new function loads `EBX` with the guest's own value but, unlike
   `R12`/`R13`/`R14`/`R15` right next to it, never saved or restored
   the real `RBX` - callee-saved under the SysV ABI this `extern "C"`
   function's own signature promises, the same contract
   `tequila_call32_with_fs` already respects with its own `push rbx`/
   `pop rbx`. Debug builds never happened to keep a live value in
   `RBX` across this call site, so every test passed there; a release
   build did (an `Err(FaultFrame32)`'s own hidden struct-return
   pointer, this time), and the resumed-guest fixture crashed - not
   inside this function's own asm at all, but later, writing through
   a now-zeroed pointer that had been sitting safely in `RBX` the
   whole time. The debug/release split, with the crash one call frame
   away from the real cause, is exactly why this one took a
   `coredumpctl gdb` disassembly at the fault `$pc` to actually see
   (an `xmm`-register struct copy writing through `rbx == 0`), not
   just a stack trace. Confirmed by reverting the `push rbx`/`pop rbx`
   pair and reproducing the same release-only crash, then restoring.

New fixture: `entry_sehresume32.s` - one real SEH frame, a null-write
fault, a handler that patches its real `CONTEXT->Eip` past the fault
(via `lea`, correctly relocation-aware the same way `entry_seh32.s`'s
own `lea eax, [handler]` already was) and returns
`ExceptionContinueExecution`; `entry()` sets `ecx`/`edx` to known,
distinct values *before* faulting and sums them *after* resuming,
proving real CPU state crossed the resume, not just the right `Eip`.
`entry_seh32.exe` (part three's own fixture) gets a second test too:
its `handler2` asks to resume without ever moving `Eip`, so the
resumed guest immediately faults again at the same instruction,
forever - this is exactly what `MAX_RESUME_ATTEMPTS` is for, and the
test now expects the bounded `LoadError::GuestFault` that gives up
rather than the old "not yet supported" error.

`MAX_RESUME_ATTEMPTS` is deliberately small (8), separate from and
much smaller than `MAX_SEH_CHAIN_LENGTH` (64): each resume attempt
that re-faults re-enters the signal handler on top of the *same* OS
thread stack (no dedicated alternate signal stack yet - still on the
"not done" list), so a bound sized like the chain-walk's own risked a
real stack overflow instead of a clean error - not yet hit in
practice at 8, but worth remembering if that number ever needs to
grow.

`tequila-abi32` gained 2 tests (24, was 22); `tequila-loader32`
gained 1 net (21, was 20 - one new round-trip test, one old test's
expectation updated, no count change there). `cargo test --workspace`,
debug and release, repeated, serial and parallel: 558 passed, 1
ignored, every run. `cargo clippy --workspace --all-targets`: no new
warnings (the only 3 remaining are pre-existing, in `tequila-pe`,
unrelated to any of this).

Not done: no dedicated alternate signal stack (the `MAX_RESUME_
ATTEMPTS` bound above is a workaround for not having one, not a
replacement); no two-pass `__finally` unwind semantics; `SIGTRAP` not
caught; resources; CRT-level termination; and every other real Win32
import.

## SEH, part five: a dedicated alternate signal stack, closing the gap part four's own workaround named

Part four's own `MAX_RESUME_ATTEMPTS` note above named the real reason
for its small bound: every resumed-and-refaulted guest re-enters the
signal handler on top of whatever stack was current at fault time -
the guest's own, or in a nested-excursion case, the host thread's -
with no dedicated alternate stack the way `tequila-host-linux`'s own
64-bit fault handling already uses. This closes that gap directly,
the same pattern: `ensure_alt_stack` (`fault32.rs`) gives each calling
thread its own 256 KiB `mmap`-backed alternate stack (far smaller
than `tequila-host-linux`'s 1 MiB - this handler never runs unwind
machinery or calls back into arbitrary host code, only builds a
`FaultFrame32` and redirects `RIP`), installed via `sigaltstack` and
torn down by a thread-local `Drop` guard when the thread ends, with
`SA_ONSTACK` added to every signal's `sigaction`. All three
`*_catching_faults` entry points call it (idempotent per thread, a
plain thread-local pointer check, not the process-wide `Once`
`install()` itself uses - `sigaltstack` is per-thread). The signal
handler's own execution no longer touches the interrupted stack at
all; the interrupted context still resumes on its own real stack
exactly as before (`sigaltstack` only relocates where the *handler*
runs, never where the resumed code does), so this does not change
`MAX_RESUME_ATTEMPTS`'s own value - that bound is still worth keeping
as a logical guard against a genuinely infinite resume loop, just no
longer the only thing standing between a pathological guest and a
real stack overflow.

New test `a_catching_call_gives_this_thread_its_own_alternate_signal_
stack`: queries `sigaltstack(NULL, ...)` after an ordinary, fault-free
catching call and checks the reported size exactly matches this
module's own 256 KiB, not just "some stack is configured" - found,
checking first, that Rust's own runtime *already* configures an
unrelated 8 KiB alternate stack on every thread for its own
stack-overflow detection, so a looser "not `SS_DISABLE`" check would
have passed whether or not this module's own installation ever ran at
all. Confirmed by commenting out every `ensure_alt_stack()` call site
and watching the test fail with exactly that - Rust's `8192` where
`262144` was expected - then restoring it.

`tequila-abi32` gained 1 test (25, was 24). `cargo test --workspace`,
debug and release, repeated, serial and parallel: 559 passed, 1
ignored, every run. `cargo clippy --workspace --all-targets`: no new
warnings.

Not done: no two-pass `__finally` unwind semantics; `SIGTRAP` not
caught; resources; CRT-level termination; and every other real Win32
import.

## SEH, part six: `SIGTRAP` is caught too — `int3` and single-stepping both

Closes the last item on part five's own "not done" list that was
small enough to take directly: `SIGTRAP` joins `SIGSEGV`/`SIGBUS`/
`SIGFPE`/`SIGILL` in `SIGNALS` (now 5 entries, matching `tequila-
host-linux`'s own array exactly), with `FaultKind32` gaining
`Breakpoint` (`int3`, real Windows's own `STATUS_BREAKPOINT`,
`0x80000003`) and `SingleStep` (the trap flag stepping one
instruction, `si_code == TRAP_TRACE`; real Windows's own
`STATUS_SINGLE_STEP`, `0x80000004`) — `tequila-loader32`'s
`exception_code_for` gained both. Distinguishing the two mirrors
`tequila-host-linux`'s own `on_fault` exactly: `TRAP_TRACE` (`2`)
means single-step, anything else (ordinarily `TRAP_BRKPT`, `1`) means
a breakpoint.

Found a real bug building the single-step test: the trap flag
(`EFLAGS` bit 8) is *not* cleared by hardware on trap delivery — it is
still set in the very context `tequila_fault32_dispatch` reads,
confirmed directly (a first version of the new test asserted the
opposite, on the reasonable-looking but wrong assumption that
exception entry clears it the way it does for some other flags).
Redirecting to `exit32` without also clearing it live, in `gregs`,
left the trap flag set for whatever ran *next* — ordinary, unrelated
64-bit host cleanup code inside `tequila_call32` itself, not the
guest at all — which then single-stepped too, faulting again almost
immediately with nothing installed to catch *that* one: a real,
reproduced crash, confirmed via `coredumpctl gdb`'s backtrace landing
exactly where predicted, several traps later inside that cleanup
path. Fixed by clearing the live flag in `gregs` right before the
redirect — `FaultFrame32::eflags` itself still reports the real,
unmodified value from the moment of the trap, for whatever caller
wants to inspect it; only what runs *after* the fault is reported
changes. Confirmed by reverting just that one line and reproducing
the exact same crash, then restoring it.

Two new tests: `an_int3_breakpoint_comes_back_as_a_breakpoint_not_a_
crash` (also checks `Eip` already points *past* the one-byte `0xCC` —
trap-style delivery, not fault-style, the same convention real
Windows's own `STATUS_BREAKPOINT` `ExceptionAddress` uses);
`a_single_step_trap_comes_back_as_a_single_step_not_a_crash` (sets
the trap flag via `pushfd`/`or`/`popfd` rather than a direct `EFLAGS`
write, since the trap it causes only starts one real instruction
later — the following `nop` — the real hardware semantics this test
exists to exercise, not a shortcut around them).

`tequila-abi32` gained 2 tests (27, was 25). `cargo test --workspace`,
debug and release, repeated, serial and parallel: 561 passed, 1
ignored, every run. `cargo clippy --workspace --all-targets`: no new
warnings.

Not done: no two-pass `__finally` unwind semantics; resources;
CRT-level termination; and every other real Win32 import.

## Real memory: `VirtualAlloc`/`VirtualFree` and `GetProcessHeap`/`HeapAlloc`/`HeapFree`

The first imports a real guest's own CRT allocator (`malloc`/`new`,
ultimately) actually depends on — every import before this one was
something a hand-assembled fixture could call directly, but no real
compiled program allocates memory any other way. `Imports::bind_
standard_heap` (`tequila-loader32`) backs `VirtualAlloc` with a real
`mmap32bit_at` per call (`lpAddress`, if given, only as a placement
*hint*, honoring `mmap32bit_at`'s own existing "never forced" limit
— this loader does not separately track `MEM_RESERVE` from `MEM_
COMMIT`, an honest, documented gap, not a soundness problem);
`VirtualFree`/`MEM_RELEASE` frees the exact mapping by address,
tracked in a small shared `HashMap<u32, usize>` (real Windows also
requires `dwSize == 0` for `MEM_RELEASE`, for the same reason: only
the original allocation's own size is ever valid to release);
`MEM_DECOMMIT` is a deliberate no-op, the same reserve/commit gap.
`GetProcessHeap` returns one fixed, opaque handle (`1`); `HeapAlloc`/
`HeapFree` are themselves backed by a fresh `mmap32bit` per call
rather than a real sub-allocating heap manager — correct, but not
space- or syscall-efficient for many small allocations, an honest
simplification rather than a real allocator implementation.

New fixture `entry_heap32.c`: writes the first *and* last byte of a
full `VirtualAlloc`'d page (proving the whole requested size is
really usable, not a token few bytes), frees it, then round-trips a
value through `HeapAlloc`/`HeapFree` too, returning one of several
distinct `0xDEAD000N` sentinels naming exactly which step failed, or
`0x600DF00D` if every step succeeded.

Sanity-checked the hard way: deliberately mapped `PAGE_READWRITE` to
read-only (`PROT_READ` alone) and confirmed the fixture's own write
to the allocated page comes back as a real `LoadError::GuestFault`
(an access violation) rather than silently passing — then restored
the correct mapping and reconfirmed success.

`tequila-loader32` gained 1 test (22, was 21). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 562
passed, 1 ignored, every run. `cargo clippy --workspace --all-targets`:
no new warnings.

Not done: no two-pass `__finally` unwind semantics; resources;
CRT-level termination; and the much longer remaining list of real
Win32 imports (`LoadLibrary`/`GetProcAddress`, file I/O beyond
`WriteFile`, synchronization primitives, and everything else a real
application beyond this handful of fixtures would actually call).

## Real file I/O: `CreateFileA`/`ReadFile`/`CloseHandle`, and `WriteFile` generalized

Completes the open/write/read/close cycle through one real file,
continuing straight down the "every other real Win32 import" item
the last entry's own "not done" list named first. `Imports::bind_
standard_file_io` (`tequila-loader32`) backs each with the real
`open(2)`/`read(2)`/`close(2)` syscalls (declared directly, matching
this crate's own existing `extern "C"` style for `write`/`gettid`
rather than adding a `libc` dependency): `CreateFileA`'s
`lpFileName` is read as a real NUL-terminated guest string, same
trust this loader already places in guest pointers elsewhere;
`dwDesiredAccess`'s `GENERIC_WRITE` bit picks `O_WRONLY` over
`O_RDONLY`, and `dwCreationDisposition` maps to the matching real
`O_CREAT`/`O_EXCL`/`O_TRUNC` combination. A handle this hands out
*is* a real fd — the same identity `GetStdHandle`'s own fixed `1`/`2`
already relied on — so `bind_standard_console_output`'s existing
`WriteFile` binding, which used to only accept those two fixed
values, was generalized to accept any handle value directly: no
separate handle table needed to keep the two methods in sync, and a
guest with both bound can now write to a `CreateFileA`-opened file
through the exact same `WriteFile` import it already had.
`CloseHandle` is a real `close(2)` except on fd `1`/`2`, deliberately
never closed for real — those are this whole *host* process's own
stdout/stderr, shared with everything else running in it, not a
resource `CreateFileA` ever handed this guest; it tells the guest it
succeeded regardless, since nothing distinguishes that from real
Windows's own behavior from the guest's side.

New fixture `entry_fileio32.c`: writes a known message to a real
(fixed) path, closes it, reopens it for reading, reads it back, and
checks every byte round-tripped — one of several distinct
`0xDEAD000N` sentinels names exactly which step failed, or
`0x600DF00D` if every step succeeded. The fixed path is the same
"real effects are fine, this is testing real behavior" choice
`entry_writefile32.c` already makes by writing to the real OS stdout;
`tequila-loader32`'s own tests already serialize through
`TEST_SERIAL`, so nothing else in the same test binary can run this
fixture concurrently with itself.

Sanity-checked the hard way: deliberately inverted the
`GENERIC_WRITE` check (`!= 0` to `== 0`), rebuilt, and confirmed the
fixture came back with its own `0xDEAD0002` sentinel (the write step
failing, exactly as predicted — the file opened read-only, so the
real `write(2)` underneath `WriteFile` failed) rather than silently
passing — then restored the correct check and reconfirmed success.

`tequila-loader32` gained 1 test (23, was 22). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 563
passed, 1 ignored, every run. `cargo clippy --workspace --all-targets`:
no new warnings (the only new warnings surfaced by this clippy run are
pre-existing ones in `tequila-runtime`, a crate untouched by this
entry).

Not done: no two-pass `__finally` unwind semantics; resources;
CRT-level termination; `LoadLibrary`/`GetProcAddress`; synchronization
primitives; and everything else a real application beyond this
handful of fixtures would actually call.

## `CRITICAL_SECTION`: a whole family bound to real no-ops, not simplified ones

Picks up the "synchronization primitives" item the last entry's own
"not done" list named. `Imports::bind_standard_critical_section`
(`tequila-loader32`) binds `InitializeCriticalSection`/
`InitializeCriticalSectionAndSpinCount`, `EnterCriticalSection`/
`TryEnterCriticalSection` (the latter resuming with `TRUE`),
`LeaveCriticalSection`, and `DeleteCriticalSection`. Unlike every
earlier "honest simplification" bound so far, these aren't
simplified at all: this loader runs exactly one guest thread, so
real contention for a critical section is not a case being
approximated away - it is a case that structurally cannot occur
here, the same way `GetCurrentThreadId`'s single real answer already
*is* the whole truth for a loader with only one thread to ask about.
`Initialize`/`InitializeAndSpinCount` zero the real 32-bit
`RTL_CRITICAL_SECTION`'s own 24 bytes - not load-bearing for the
no-op `Enter`/`Leave` (neither ever reads the structure back), but a
deterministic value beats leaving whatever garbage the guest's own
stack or `.bss` already held.

This matters past any fixture that calls the family directly:
several real C runtimes, MinGW's included, call
`InitializeCriticalSection` during their own startup to serialize
heap access - a real guest's `main` never even running without this
bound is a more realistic failure mode than a guest that calls these
by name itself.

New fixture `entry_criticalsection32.c`: deliberately fills a static
`CRITICAL_SECTION` with `0xFF` before calling `Initialize` (so the
zero-check afterward is a real proof something was written, not a
tautology a fresh, already-zero `.bss` variable would pass
regardless), then exercises every bound function in the family,
returning a distinct `0xDEAD000N` sentinel naming exactly which step
failed, or `0x600DF00D` if every step succeeded.

Sanity-checked the hard way: shrank the zeroing write from 24 bytes
to `0`, rebuilt, and confirmed the fixture's own `0xDEAD0001`
sentinel (the zero-check failing, exactly as predicted) came back
instead of silently passing — then restored the real byte count and
reconfirmed success.

`tequila-loader32` gained 1 test (24, was 23). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 564
passed, 1 ignored, every run. `cargo clippy --workspace --all-targets`:
no new warnings.

Not done: no two-pass `__finally` unwind semantics; resources;
CRT-level termination; `LoadLibrary`/`GetProcAddress`; and everything
else a real application beyond this handful of fixtures would
actually call.

## Resources: `FindResourceA`/`LoadResource`/`SizeofResource`/`LockResource`, against a real `.rsrc` section

Picks up "resources" from the last several entries' own "not done"
list - and, unlike `LoadLibrary`/`GetProcAddress` (which needs real
second-module files this loader has no way to supply) or two-pass
`__finally` unwind semantics (which needs a new "call back into the
guest from inside an already-active excursion" CPU primitive this
loader does not have yet), resources needed neither: `tequila-pe`
already parses a real `.rsrc` directory tree (`PeImage32::resources`,
built for an earlier TLS/resources investigation and never used until
now), and every resource byte already lives inside the same mapped
image section every other import here already trusts.

`Imports` gained one new piece of cross-cutting state, the same shape
as `bind_standard_last_error`'s shared cell: a `ResourceContext`
(`base`, the parsed `ResourceDirectory`, and a flat `data_rva`-plus-
`base` -> `size` map) behind `Imports::set_resources`, called once by
`load_and_run_with_imports` right after `bind_imports` - the first
point this image's real mapped `base` is known, which a resource's
`data_rva` means nothing as a guest address without. No earlier
`bind_standard_*` method needed its own image's base address to answer
a guest call at all; this is the first one that does.

`Imports::bind_standard_resources` binds all four imports, only for
`hModule == NULL` ("this executable" - the only module this loader can
ever run, with no `LoadLibrary` to load a second one). `FindResourceA`
walks the real three-level Type/Name/Language tree (`find_resource`),
matching each of `lpType`/`lpName` the real `MAKEINTRESOURCE` way - an
integer id if the value's high 16 bits are zero, otherwise a real guest
ASCII string, compared case-insensitively against a `ResourceId::Name`
(real Windows resource name matching always is). Its own `HRSRC`
*is* the resource's real, final guest address (`base + data_rva`) -
not a separate handle table, since that address is already exactly
what `LoadResource`/`LockResource` need to hand back, and
`SizeofResource`'s own lookup is keyed by it directly.
`LoadResource` resumes with that same address unchanged, and
`LockResource` is a plain identity function - both match real, modern
Windows's own behavior exactly: resources are not actually copied or
moved by either call. Picking a resource's language is not locale-aware
at all - `find_resource` always takes the first language entry a
matching Type/Name pair has, an honest simplification for a loader
with no notion of a guest's own locale to begin with.

New fixture `entry_resources32.c`, paired with a real `entry_resources32.rc`
(embedded by `i686-w64-mingw32-windres`, not hand-built): two real
`RT_RCDATA` resources, one found by numeric id (`101`), one by a real
string name (`"MYNAMED"`, looked up once in a different case too - a
real proof the match is case-insensitive, not exact-string luck), plus
one lookup for an id that does not exist at all, which must come back
`NULL`. `tools/build-pe32-fixtures.sh` gained a `windres` step, run only
for a `.c` fixture with a matching `.rc` file.

Checked the hard way, before writing the fixture's own expected values:
a throwaway `windres`-plus-`objdump` probe, then `tequila-pe`'s own
`resources()` against the real linked `.exe`, to confirm a plain
quoted-string `RCDATA` item's parsed `size` is exactly its character
count, with *no* implicit NUL terminator (unlike a C string literal's
own `sizeof`) - the fixture compares against `sizeof(...) - 1`, not a
guessed value.

Sanity-checked the hard way, twice: (1) changed the name match from
`eq_ignore_ascii_case` to plain `==` and confirmed the fixture's own
differently-cased lookup failed with exactly its predicted
`0xDEAD0007` sentinel, not a silent pass; (2) changed `find_resource`'s
returned address from `base.wrapping_add(data.data_rva)` to plain
`data.data_rva` (dropping `base`) and confirmed `SizeofResource` came
back `0` - the predicted `0xDEAD0002` - since the `sizes` map is keyed
by the real, `base`-included address. Both reverted after confirming.

`tequila-loader32` gained 1 test (25, was 24). `cargo test --workspace`,
debug and release, repeated, serial and parallel: 565 passed, 1
ignored, every run. `cargo clippy -p tequila-loader32 --all-targets`:
no new warnings (the only 3 are pre-existing, in `tequila-pe`, unrelated
to any of this).

Not done: no two-pass `__finally` unwind semantics (still needs a new
"call into the guest from inside an already-active excursion" CPU
primitive - investigated this session: real x86 `RtlUnwind`, per
Wine's own `dlls/ntdll/signal_i386.c`, does *not* itself jump to
`TargetIp` at all - it captures the context at its own call site,
walks/pops frames calling each handler with `EXCEPTION_UNWINDING` set,
then resumes *there* with `EAX` set to `ReturnValue`; the actual jump
to `TargetIp` is the *caller's* own job, done right after the call
returns - which simplifies the "what does RtlUnwind return" question a
lot, but a hand-written fixture's own unwound frame handlers still need
calling while the outer excursion is active, the real gap); CRT-level
termination; `LoadLibrary`/`GetProcAddress` (no real second-module
files to load); and everything else a real application beyond this
handful of fixtures would actually call.

## `GetModuleHandleA`/`GetModuleHandleW`/`GetProcAddress`, self-targeted only

Picks up a real, correctly-scoped slice of `LoadLibrary`/
`GetProcAddress` from the last entry's own "not done" list - not the
whole thing (still needs real second-module files this loader has no
way to supply, the same gap that item has had all along), but a guest
looking up one of its *own* module's exports needs no second module at
all: `tequila-pe` already parses a real export directory
(`PeImage32::exports`), and every exported byte already lives inside
the same mapped image section every other import here already trusts
- the exact same shape of "picks up the item without the part that
actually needs `LoadLibrary`" as resources' own entry did for
`FindResourceA`.

`Imports` gained a second shared cell alongside `ResourceContext`
(`ExportContext`: `base` and the parsed `Vec<ExportedFunction>`),
set by `Imports::set_exports`, called from `load_and_run_with_imports`
right next to `Imports::set_resources` - same timing, same reason
(`rva` means nothing as a guest address before `base` is known), kept
as its own separate field rather than folded into `ResourceContext`
since the two are read independently by different imports and nothing
requires them to move together.

`GetModuleHandleA`/`GetModuleHandleW` resume with this image's own real
`base` (a real `HMODULE` *is* its module's load address) only when
`lpModuleName` is `NULL`; `GetProcAddress` honors real Windows's own
`hModule == NULL` rule too - checked against Wine's own
`dlls/kernel32/module.c` rather than guessed: a null `hModule`
defaults straight to the current module's own image base there, the
same as this binding does - and refuses any *other* `hModule` value,
since the only real `HMODULE` this loader can ever hand out is its
own. `lpProcName` follows the same `MAKEINTRESOURCE` convention
`FindResourceA` already does (ordinal if the high 16 bits are zero,
else a real guest string), but the name match is case-*sensitive* -
real Windows's own `strcmp`-based export lookup
(`find_named_export`, `dlls/ntdll/loader.c`), genuinely different from
`FindResourceA`'s own case-*insensitive* resource-name rule, confirmed
against Wine's source rather than assumed consistent with it. A
forwarder export (`ExportedFunction::forwarder: Some(..)`) is an
honest miss, not a guess - there is no real second module to forward
into.

New fixture `entry_getprocaddress32.c`: exports two real functions of
its own (`ExportedFunction`/`AnotherExport`), found and *actually
called* through the real resulting guest pointer - not just checked
for non-`NULL` - by name (once via `GetModuleHandleA(NULL)`'s own
handle, once via `GetProcAddress(NULL, ...)`'s "defaults to this
module" rule) and by ordinal, plus three lookups that must come back
`NULL`: an unknown name, a non-existent module name, and a bogus
`HMODULE` that is neither `NULL` nor this module's own.

Checked the hard way before writing the fixture's own ordinal
constant: a throwaway `tequila-pe`-based probe against the real linked
`.exe` showed the linker assigns ordinals alphabetically by each
export's own *decorated* stdcall name (`AnotherExport@4` got ordinal
1, `ExportedFunction@0` got ordinal 2), not declaration order - an
earlier guess (declaration order, ordinal 1 for `ExportedFunction`)
would have been simply wrong, not a near-miss.

Sanity-checked the hard way, twice: (1) disabled the `hModule`
self-check entirely and confirmed the bogus-`HMODULE` lookup came back
non-`NULL`, failing with exactly its predicted `0xDEAD000A` sentinel
rather than silently passing; (2) shifted the ordinal comparison by
one and confirmed the ordinal lookup failed with exactly its predicted
`0xDEAD0006`. Both reverted after confirming.

`tequila-loader32` gained 1 test (26, was 25). `cargo test --workspace`,
debug and release, repeated, serial and parallel: 566 passed, 1
ignored, every run. `cargo clippy -p tequila-loader32 --all-targets`:
no new warnings (the only 3 are pre-existing, in `tequila-pe`,
unrelated to any of this).

Not done: no two-pass `__finally` unwind semantics (see the last
entry's own note - still needs a new CPU primitive); CRT-level
termination; real `LoadLibrary` (a second module's own real file to
load - still the one piece of the "LoadLibrary/GetProcAddress" item
this loader cannot do at all); and everything else a real application
beyond this handful of fixtures would actually call.

## The real blocker named, then built: `GateOutcome::Jump` and `Continuation`, the nested-call primitive two-pass unwind needed

Checked what this is all actually for, directly, rather than guessing
between the "not done" list's remaining items: `RootsMagic-12-Setup.exe`
itself (`~/rootsmagic-wine-test/RootsMagic-12-Setup.exe`, a real,
already-owned file - RootsMagic the *application* is 64-bit and already
runs; its *installer* is the 32-bit stub this whole track exists for).
`objdump -p` against the real file shows a large, real Inno-Setup-shaped
import surface (`comctl32`/`user32`/`oleaut32`/`advapi32`, almost
entirely the `W` (wide) variants, `TlsGetValue`/`TlsSetValue`,
`CreateThread`, real window/COM/registry calls) - running it for real is
many sessions away, not a next step. But `KERNEL32.dll::RtlUnwind` is
right there in that real import list, which settles a real question:
two-pass `__finally` unwind semantics is not a hypothetical nice-to-have,
it is a confirmed, real blocker for the one installer this whole
32-bit track exists to eventually run.

The actual blocker investigated last entry - dispatch_seh's single
synchronous handler-chain walk works from *outside* any active
excursion (called only after `call32_with_fs32_catching_faults` has
already returned with a caught fault - confirmed by rereading
`load_and_run_with_imports` itself: the match on `Err(fault)` runs
*after* that call, `CALL_LOCK` already released); a `Gate` handler
(`RtlUnwind`, called by the guest *while* an excursion is still active)
cannot reuse that same path to call a guest frame handler without
re-acquiring the same, non-reentrant `CALL_LOCK` a `Mutex<()>` on the
very same thread - a real deadlock, not a style objection.

Found a way around needing that reentrant call at all, by rereading
real x86 `RtlUnwind`'s own semantics directly from Wine's
`dlls/ntdll/signal_i386.c` rather than assuming: it does *not* itself
jump to `TargetIp` - it captures the context at its own call site
(`RtlCaptureContext`), walks/pops frames calling each one's handler
with `EXCEPTION_UNWINDING` set, then resumes *there* via `NtContinue`
with `EAX` set to `ReturnValue`. The actual jump to `TargetIp` is the
*caller's own* job, done right after the call returns (real
compiler-generated code emits `call RtlUnwind` immediately followed by
`jmp TargetIp`) - meaning `RtlUnwind`'s own real job is only "call each
intervening frame's handler in turn, then resume exactly where it was
called from with `EAX = ReturnValue`," never a foreign jump at all.

That walk still needs to call 32-bit handler functions one after
another without ever truly returning to a single waiting Rust stack
frame in between - the real nested-call shape - but it turns out to
need no new raw assembly at all, because `tequila_gate_dispatch`
already treats a gate's own "resume 32-bit execution" path completely
generically: `out_eip32`/`out_esp32` can be *any* values Rust computes,
not only ones derived from the calling convention's own return
address and argument count. Two small, purely-Rust-level additions in
`tequila-abi32` (`gate.rs`) exploit that directly:

- **`GateOutcome::Jump { eip, esp, eax }`**: resumes 32-bit execution
  at an address and stack pointer the handler names outright, with
  `eax` already in place - one new match arm in
  `tequila_gate_dispatch`, reusing the exact same "Resume" out-pointer
  path `Return` already uses, no assembly changed at all.
- **`Continuation::new(handler: impl Fn(u32) -> GateOutcome)`**: a
  landing point for 32-bit code that reaches it via a plain near
  `ret`, not a `call` - built to be planted as the fake "return
  address" below a `Jump`-redirected function call. An ordinary
  `Gate`'s own landing pad cannot serve this: `tequila_gate_glue`'s
  very first instruction (`mov rax, rsp`) already uses `EAX` as
  scratch, destroying a just-returned cdecl value before any Rust code
  could see it. `Continuation` instead runs one extra real 32-bit
  instruction first, in a small dedicated stub - `mov [scratch], eax`
  (opcode `A3`), saving the value to its own 4-byte slot while still
  genuinely in 32-bit mode - before falling into an ordinary
  zero-argument `Gate` whose handler reads that slot back and hands it
  to the real closure as a plain `u32` ("the real return value," not a
  stdcall argument - nothing pushed it).

Together: a `Jump` to a real 32-bit function, with a `Continuation`'s
own `entry()` planted as its fake return address, lets Rust call one
guest function after another - deciding what runs next after *each*
one's own real return value - all without ever re-entering
`call32`/`call32_with_fs32` or touching `CALL_LOCK` at all, since
nothing here is a fresh excursion: it is the *same* already-active one,
just redirected, the exact same already-proven mechanism every
ordinary `GateOutcome::Return` already resumes 32-bit execution
through.

Three new tests in `tequila-abi32`'s own `tests::gate` module, each
proving one real piece before any of this goes near
`tequila-loader32`'s real SEH code:
`gate_jump_redirects_execution_to_an_arbitrary_address_with_a_given_eax`
(Jump alone - a hand-assembled `dest` that only runs if Jump really
redirected there, verified by a second gate call whose own argument is
`dest`'s own `push eax`, proving `eax` crossed the redirect too, not a
leftover register); `a_continuation_observes_the_real_eax_a_guest_ret_left_there`
(Continuation alone - ordinary straight-line guest code, `push
continuation.entry(); mov eax, DISPOSITION; ret`, no Jump involved at
all); `a_jump_whose_return_address_is_a_continuation_completes_a_full_nested_call_round_trip`
(both together - the *exact* shape two-pass unwind needs: Jump to a
hand-assembled "handler" that returns a known value via a plain `ret`,
landing on a `Continuation` that observes it and finishes with a value
derived from it, proving the real return value crosses the whole
redirect-call-return chain intact).

Sanity-checked the hard way, twice: (1) pointed `Continuation`'s own
`mov [scratch], eax` at `scratch + 8` instead of `scratch` and
confirmed both tests that exercise it failed with the real, literal
stale value (`0`, a never-written fresh mapping) instead of the real
disposition, not a crash masking the bug; (2) shifted `Jump`'s own
`eip` by one byte and confirmed a real `SIGSEGV` (landing mid-
instruction) rather than a silent pass. Both reverted after confirming.

`tequila-abi32` gained 3 tests (30, was 27). `cargo test --workspace`,
debug and release, repeated, serial and parallel: 569 passed, 1
ignored, every run. `cargo clippy -p tequila-abi32 --all-targets`: no
new warnings (two pre-existing doc-list-indentation warnings in this
same new text were fixed in passing, not left for a future clippy run
to flag).

Not done: this is the primitive alone, not yet wired into
`tequila-loader32`'s own `RtlUnwind` binding or real two-pass unwind
walk (the actual chain-walking logic, the new fixture with real
`__finally`-shaped handlers, and the `teb`-address shared cell
`RtlUnwind`'s own closure will need, the same pattern `resources`/
`exports` already established) - a real next step now that the
primitive it depends on is built and proven, not a new open question;
CRT-level termination; real `LoadLibrary`; and everything else a real
application beyond this handful of fixtures would actually call.

## RtlUnwind itself: the real two-pass unwind walk, wired into tequila-loader32

Used the primitive the last entry built: `KERNEL32.dll::RtlUnwind`
(confirmed, via a throwaway MinGW probe in the scratchpad, that
`libkernel32.a`'s own import library really does provide it, matching
the real installer's own import list from two entries ago) is now
bound to its own real two-pass-unwind semantics, not a guessed or
simplified stand-in.

A new field on `Imports` (`teb: Arc<Mutex<Option<u32>>>`, set by
`Imports::set_teb`, called from `load_and_run_with_imports` right
after `build_teb` - the same pattern `set_resources`/`set_exports`
already established, for the same reason: nothing before that point
has a real guest TEB address to give `RtlUnwind`'s own `fs:[0]` walk)
makes the running image's real TEB reachable from `RtlUnwind`'s own
closure, built at `bind_imports` time, well before any TEB exists.

The walk itself (`UnwindState`/`unwind_step`, plus
`Imports::bind_standard_rtlunwind`) calls each intervening frame's
real handler in turn via `GateOutcome::Jump`, landing each one's own
return value back in Rust via a single shared `Continuation` - exactly
the shape the primitive exists for - never touching
`call32_with_fs32_catching_faults`/`CALL_LOCK` at all, since this walk
is the *same* already-active excursion the guest's own call into
`RtlUnwind` started, merely redirected. `UnwindState` carries
`target_frame`/`return_value`/`finish_eip`/`finish_esp` (the last two
captured via `tequila_abi32::current_frame()` - a new, small, purely
additive piece of `tequila-abi32` this entry also needed: a
`thread_local!` recording `(guest_esp, return_addr)` for whichever
gate handler is currently running, since `RtlUnwind`'s own handler has
no other way to learn its own real call site once it must finish via
`Jump` rather than an ordinary `Return`) between one frame's handler
call and the next, since no single waiting Rust stack frame survives
across the whole walk.

Found, and fixed, one real bug the hard way before ever getting a
clean pass: the first attempt wrote each handler's 4 real cdecl
arguments starting at `call_esp + 0`, copying `dispatch_seh`'s own
layout verbatim - but `dispatch_seh` gets away with that only because
it calls through `call32_with_fs32_catching_faults`, which pushes its
own fake return address onto the guest stack automatically (the same
thing any `call32` entry does - confirmed directly from the `current_
frame` primitive's own test, which had to account for exactly this
extra, easy-to-forget push when computing its own expected values).
`GateOutcome::Jump` does no such thing, so the handler's first real
argument landed where its *return address* needed to be, and the
actual return address (this walk's own shared `Continuation`) never
got written at all. Running the fixture surfaced this immediately, as
a real `SIGSEGV` inside the host process's own signal-based fault
catching (`eip` pointing at an unmapped address, not a crash inside
Tequila itself) - fixed by writing the 4 arguments at `call_esp + 4`
through `+ 16` instead, and reserving 4 extra bytes of `call_esp`'s
own headroom for the return-address slot this convention (unlike
`dispatch_seh`'s own) needs but never gets automatically.

The real fixture (`entry_rtlunwind32.c`, `tests/pe32/README.md`'s own
entry explains it fully) installs two real `EXCEPTION_REGISTRATION_
RECORD`s by hand (the same real push-based mechanism `entry_seh32.s`
uses, but from inside one atomic GCC inline-asm block this time - the
whole install/call/restore sequence has to balance its own net `ESP`
effect to zero by the time it ends, since this loader's fixtures have
no real compiler-level SEH support to keep the C compiler's own idea
of `ESP` in step with frames installed by hand any other way), then
calls the real import with `TargetFrame` naming the *second* (lower)
frame, checking: the first frame's handler actually ran with a real
`EXCEPTION_UNWINDING` flag set (not a zeroed/default record); the
second frame's own handler (`TargetFrame` itself) never ran at all
(real `RtlUnwind` unwinds everything *before* `TargetFrame`, never
`TargetFrame`'s own handler - the same real `pEndFrame` semantics);
`ReturnValue` came back in `EAX` once the call "returns" (confirmed by
declaring this fixture's own `RtlUnwind` extern as returning a value,
not `VOID` as MSDN's own simplified declaration does - a deliberate,
documented choice, not an error: the real ABI already puts a value in
`EAX` there regardless of what the declared type claims); and `fs:[0]`
ends up pointing at exactly the second frame, with the first
genuinely unlinked.

Sanity-checked the hard way, twice more, beyond the bug already found
above: (1) zeroed the `EXCEPTION_UNWINDING` flag this binding sets and
confirmed the fixture failed with exactly `0xDEAD0002` (the first
frame's handler no longer saw it); (2) removed the `target_frame`
check from `unwind_step`'s own stop condition and confirmed the walk
unwound one frame too many, failing with exactly `0xDEAD0001`
(`TargetFrame`'s own handler ran, which real `RtlUnwind` must never
do); (3) shifted `finish_esp` by 4 bytes and got a real `SIGSEGV`
(`LoadError::GuestFault`) rather than a silent pass, confirming that
value is genuinely load-bearing. All three reverted after confirming.

`tequila-abi32` gained 1 more test (32, was 31 - `current_frame`'s
own); `tequila-loader32` gained 1 (27, was 26). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 571
passed, 1 ignored, every run. `cargo clippy -p tequila-loader32 -p
tequila-abi32 --all-targets`: no new warnings (the three remaining are
pre-existing, in `tequila-pe`, untouched this session).

Not done, still: only a `NULL` `ExceptionRecord` argument is supported
(this binding always builds its own minimal one rather than
forwarding a real caller-supplied record); any handler disposition
other than `ExceptionContinueSearch` ends the walk early rather than
implementing a real nested-exception/collided-unwind second pass (the
same honest limit `dispatch_seh`'s own single-pass dispatch already
carries); no `CONTEXT` is built for the unwind pass at all (an honest
gap - nothing about a normal local unwind needs a handler to inspect
real register state, and this loader's own fixture so far confirms
that rather than assuming it); CRT-level termination; real
`LoadLibrary`; `W` (wide-string) variants of nearly every `A` import
this loader has bound so far (confirmed, from the real installer's own
import list, to be the overwhelming majority of what it actually
calls - a strong candidate for the next increment); and everything
else a real application beyond this handful of fixtures would
actually call.

## First W import: FindResourceW, confirmed directly against the real installer's own import table

Picked up the "not done" list's own top candidate: re-ran `objdump -p`
against `~/rootsmagic-wine-test/RootsMagic-12-Setup.exe` itself (not
just recalled from memory) and extracted its full, real 150-entry
import list across all four DLLs it actually links
(`kernel32.dll`/`user32.dll`/`advapi32.dll`/`oleaut32.dll`). Confirms
the earlier "W variants dominate" note directly: only
`GetModuleHandleW` (already bound) and `FindResourceW` among this
loader's own already-bound `A` imports' `W` counterparts are in that
real list at all; everything else it imports is new ground entirely
(`CreateFileA`/`CreateFileW` — neither is even in the real installer's
own list, so that candidate pairing, considered and passed over, was
never actually real). `FindResourceW` stood out as the one concrete,
real, already-half-built next step: `FindResourceA` already has a
fully real, tested implementation, only the guest string's own
encoding differs.

Real Windows's own `FindResourceW` is not a separate matching rule
from `FindResourceA` — confirmed against Wine's own
`dlls/kernel32/resource.c`, not assumed: `find_entry_by_name`
internally converts an `A` name to wide and runs *both* through the
very same case-insensitive `RtlEqualUnicodeString` comparison. A PE
resource directory's own `Name` entries are, separately, always stored
as real UTF-16 regardless of which of the two calls is used to look
one up later — already true of `tequila-pe`'s own `ResourceId::Name`,
which was already a decoded `String`, not raw bytes, before this
entry. Put those two facts together and `FindResourceW` needed no
different resource-tree walk at all, only a different guest-string
read for its own `lpName`/`lpType` arguments.

Refactored `find_resource` to take its own name-matching function as a
parameter (`resource_id_matches` or the new `resource_id_matches_wide`)
instead of hard-coding the ASCII one — the exact same three-level
Type/Name/Language walk, shared rather than duplicated.
`resource_id_matches_wide` reads a NUL-terminated UTF-16LE string by
hand (no `CStr`/wide-string helper already existed in this crate for
it) the same way `resource_id_matches`'s own `CStr::from_ptr` reads an
ASCII one, then compares with the same `eq_ignore_ascii_case` rule.
Bound `KERNEL32.dll`'s `FindResourceW` (3 args, same shape as
`FindResourceA`) right alongside it in `bind_standard_resources`.

New fixture `entry_resources_w32.c`, with its own `entry_resources_w32.rc`
— byte-for-byte the same `.rsrc` source `entry_resources32.rc` already
has (confirming directly, not just asserting, that the resource data
itself needs nothing different for `W`), but calling `FindResourceW`
with real wide-string literals instead of `FindResourceA`'s ASCII
ones, covering the same cases entry_resources32 already proved for the
`A` side: a numeric id, a string name matched case-insensitively
(looked up once in each case), and a miss that must come back `NULL`.

Sanity-checked the hard way, twice: (1) changed the match back to an
exact `==` (case-sensitive) comparison — the differently-cased lookup
failed with exactly `0xDEAD0007`, the fixture's own sentinel for that
exact step, confirming the case-insensitive comparison is genuinely
what's running, not an accident of the fixture's own strings already
matching exactly; (2) zeroed `resource_id_matches_wide`'s own
`IS_INTRESOURCE_LIMIT`, forcing even the numeric-id lookup through the
string-match arm — failed immediately with exactly `0xDEAD0001`, the
very first step, confirming `FindResourceW`'s own integer-id branch
is actually load-bearing rather than something the fixture's
string-based cases alone already cover. Both reverted after
confirming.

`tequila-loader32` gained 1 more test (28, was 27). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 572
passed, 1 ignored, every run. `cargo clippy -p tequila-loader32 -p
tequila-abi32 --all-targets`: no new warnings (the same three
pre-existing ones, in `tequila-pe`, untouched).

Not done, still: every other `W` import the real installer's own list
names — `GetModuleFileNameW`, `GetSystemDirectoryW`,
`GetTempPathW`, `CreateFileW`/`CreateDirectoryW`/`DeleteFileW`,
`MultiByteToWideChar`/`WideCharToMultiByte` (no `A`/`W` pair of their
own, but the real, single most load-bearing pair for *any* of the
above, since almost every wide-string-consuming import needs a guest's
own narrow strings converted to call them at all — a strong next
candidate precisely because it unblocks several others at once,
confirmed from the list, not guessed), `LoadLibraryA`/`LoadLibraryW`/
`LoadLibraryExW` (a real second module — the same `LoadLibrary` gap
already named), the whole `user32.dll`/`advapi32.dll`/`oleaut32.dll`
surface (no binding of any kind exists yet for any of the three — this
loader has so far only ever bound `KERNEL32.dll` imports); and
everything else a real application beyond this handful of fixtures
would actually call.

## MultiByteToWideChar/WideCharToMultiByte: the pair the real installer's own import table named as most load-bearing

Picked up the previous entry's own named next candidate directly:
`next_step.md` had already confirmed, from a fresh `objdump -p` of the
real `RootsMagic-12-Setup.exe` installer's own import table, that
`MultiByteToWideChar`/`WideCharToMultiByte` unblock more of the
installer's remaining real imports than any other single pair, since
nearly every wide-string-consuming import it calls needs a guest's own
narrow strings converted to call at all.

Ported the accepted-codepage *list* for each — `0`/`437`/`1252`/`65001`
for `MultiByteToWideChar`, `0`/`1252`/`65001` for `WideCharToMultiByte`
(the same real asymmetry, not introduced here) — directly from
`tequila-runtime`'s own already-field-tested `TEXT.ANSI_TO_WIDE`/
`TEXT.WIDE_TO_ANSI` bindings (`crates/tequila-runtime/src/behaviors/
version.rs`), rather than re-deriving which code pages a real guest
actually needs from scratch - the same principle this whole project
already follows for real Win32 behavior generally, applied here to
avoid guessing the same thing twice in two different crates.

Found, while porting, a real gap in what was being ported: that
64-bit `MultiByteToWideChar` binding decodes every code page's source
bytes identically (`char::from(byte)`, a real one-byte-per-character
mapping) even under `CP_UTF8` - silently wrong for any real multi-byte
UTF-8 sequence, not merely an approximation the way the same choice is
for the other three code pages (which have no real per-code-page table
behind them there either, but whose *real* one-byte encoding actually
is one byte per character). Confirmed this the straightforward way: a
real two-byte UTF-8 sequence (e-acute, `0xC3 0xA9`) byte-decoded that
way comes out as two separate wrong code points
(`U+00C3`/`U+00A9`) instead of collapsing to the one real code point
(`U+00E9`) UTF-8 actually encodes. Did not repeat that gap here:
`MultiByteToWideChar`'s own `CP_UTF8` path genuinely decodes UTF-8
(`String::from_utf8_lossy`), while the other three code pages keep the
same honest Latin-1-shaped approximation already established
elsewhere in this project. `WideCharToMultiByte`'s own `CP_UTF8` path
was already correct either way - `String::as_bytes()` on an already-
decoded Rust `String` is genuine UTF-8 by construction, not an
approximation, so no equivalent gap existed on that side to begin
with. Flagged this as worth back-porting to `tequila-runtime` itself,
not attempted in this entry (a different crate, a real `Host::read`/
`write`-shaped call site, not touched here).

New fixture `entry_textconv32.c` covers: a real multi-byte UTF-8
sequence converted to UTF-16 including its trailing NUL
(`cbMultiByte == -1`); a required-size query (`NULL` destination); an
explicit byte count under `CP_ACP` with no trailing NUL added; a full
UTF-8 round trip back through `WideCharToMultiByte`; a too-small
destination buffer (must fail with `0`, not truncate); a code point
above `0xFF` (the EURO SIGN, `U+20AC`) that cannot survive a non-UTF8
target code page and must come back substituted with a real `'?'`,
with `lpUsedDefaultChar` reporting that; `CP_UTF8`'s own real
documented refusal of `lpDefaultChar`/`lpUsedDefaultChar` together;
and an unsupported code page, refused outright.

Sanity-checked the hard way, twice: (1) reverted `MultiByteToWideChar`'s
own `CP_UTF8` path back to the same byte-wise decode every other code
page uses (deliberately reintroducing the gap just described) - failed
with exactly `0xDEAD0001`, the fixture's own first step, with the
real byte count confirming it (`6`, not the real `5` - one unit too
many, the un-collapsed two-byte sequence); (2) widened
`WideCharToMultiByte`'s own above-`0xFF` substitution threshold to
`0xffff`, letting the EURO SIGN's low byte (`0xAC`) leak through
untouched instead of substituting `'?'` - failed with exactly
`0xDEAD0008`, the fixture's own sentinel for that exact step. Both
reverted after confirming.

`tequila-loader32` gained 1 more test (29, was 28). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 573
passed, 1 ignored, every run. `cargo clippy -p tequila-loader32
--all-targets`: no new warnings (the same three pre-existing ones, in
`tequila-pe`, untouched).

Not done, still: no genuine per-code-page table for `0`/`437`/`1252` -
all three remain the same honest one-byte-per-character Latin-1-shaped
approximation (real `1252` disagrees with Latin-1 in its `0x80..0x9F`
control range; real `437` is a wholly different DOS-era table above
`0x7F`); a real invalid/truncated UTF-8 byte sequence decodes via lossy
replacement rather than a genuine Windows caller's own
`ERROR_NO_UNICODE_TRANSLATION`; neither binding sets a last-error value
on any failure path, the same no-last-error-integration gap already
named for `FindResourceA`/`FindResourceW`; the same latent `CP_UTF8`
byte-wise-decode gap this entry found and fixed here still lives,
unfixed, in `tequila-runtime`'s own sibling binding; `LoadLibraryA`/
`LoadLibraryW`/`LoadLibraryExW` (a real second module); the whole
`user32.dll`/`advapi32.dll`/`oleaut32.dll` surface (still entirely
unbound); and everything else a real application beyond this handful
of fixtures would actually call.

## OLEAUT32.dll: the first binding for a module other than KERNEL32, plus a genuinely interesting, separately-flagged infrastructure finding

Picked `SysAllocStringLen`/`SysFreeString`/`SysReAllocStringLen` (real
`BSTR` management) and `VariantInit`/`VariantClear`/`VariantCopy` (the
three `VARIANT` imports needing no real COM object model) — six of the
real installer's own fifteen `OLEAUT32.dll` imports, this loader's
first binding of any kind for a module other than `KERNEL32.dll`.

A real 32-bit `BSTR`'s own layout (a 4-byte byte-length prefix
immediately *before* the pointer a guest is ever given) and a real
32-bit `VARIANT`'s own layout (`vt` at offset `0`, a real 8-byte value
union starting at offset `8`) were both confirmed directly, not
assumed: the first against Wine's own `dlls/oleaut32/oleaut.c`
(`bstr_t`, `bstr_alloc_size`, `bstr_from_str`), the second against
MinGW's own `oaidl.h` (`struct tagVARIANT`) — both real Wine/MinGW
source trees already present on this machine outside the repo. Each
`BSTR` gets its own fresh page-rounded `mmap32bit` mapping, tracked by
real base address in its own `HashMap<u32, usize>` table, the same
by-address technique `bind_standard_heap` already established, so
`SysFreeString` can give `munmap32` the exact length it requires.
`VariantClear`/`VariantCopy` only really have cleanup/deep-copy work
to do for `VT_BSTR` among the types a real RootsMagic-12-Setup-shaped
caller plausibly hands this loader — `VT_DISPATCH`/`VT_UNKNOWN`
reference counting, `VT_SAFEARRAY`/`VT_ARRAY` destruction, and
`VT_RECORD` are honest, named gaps, not a correct implementation of
those.

New fixture `entry_oleaut32.c` covers a real `BSTR`'s own length
prefix, a `NULL`-source zero-fill, growing and shrinking a `BSTR` in
place (a new source given, and none given - preserving old content),
`VariantInit`'s real 16-byte zero-fill, `VariantClear` freeing a
`BSTR` and resetting to `VT_EMPTY`, `VariantCopy` deep-copying a
`BSTR` into a distinct allocation, shallow-copying a plain numeric
`VARTYPE`, and its own real, documented no-op when source and
destination are the same `VARIANT`.

Verified the implementation itself three independent ways before
trusting it: (1) the real guest-executed fixture, which passes
reliably (confirmed 5 repeats); (2) a throwaway pure-Rust probe that
calls every bound closure directly with hand-built guest buffers,
bypassing `call32`/`Gate` entirely - also clean; (3) the two hard-way
sanity checks below, each of which printed exactly its predicted
failure sentinel before anything else happened.

**A genuinely separate, real, reproducible finding, surfaced by the
hard-way process itself rather than by the feature's own logic:** once
a guest run through this binding performs roughly a dozen or more
total `mmap`/`munmap` calls within one `call32_catching_faults`
excursion (confirmed by bisection: fewer than that, through several
different reduced fixtures each exercising a different subset of the
six imports, never reproduced it; the full fixture's real sequence
does), a *later, unrelated* Rust panic in the same test process
(proven unrelated to the guest run itself: an already-succeeding run,
failed only by comparing its own correct `0x600DF00D` result against a
deliberately wrong expected constant, reproduces it identically) is
followed by a real process-ending `SIGSEGV`, in Rust's own
backtrace-printing machinery, well after the guest excursion itself
has already returned. Bisection (documented above) rules out the
binding's own logic as the cause — confirmed independently correct in
isolation — and rules out "any test that calls `load_and_run_with_
imports`" too: the exact same deliberately-wrong-assertion probe,
run against `bind_standard_resources`'s own already-shipped
`FindResourceW` test and against `bind_standard_heap`'s own
`HeapAlloc`/`VirtualAlloc` test (which *also* calls `mmap32bit`/
`munmap32` from inside a Gate handler, just far fewer times per run),
fails cleanly both times, with no crash. This points at `tequila-
abi32`'s own `call32_catching_faults`/signal-handling machinery having
some real, volume-dependent limit around many `mmap`/`munmap` syscalls
happening while a guest excursion is active, not yet understood - a
real item for a future, dedicated investigation in that crate, out of
scope for this one. It does **not** affect this binding's own
correctness: the shipped test only ever takes this path if it is
actually failing, never on a genuine pass, so it changes nothing about
what a developer sees today, only what they would see if a real future
regression broke this feature (a `SIGSEGV` instead of a clean failure
message) - worth fixing, but a `tequila-abi32` problem, not a
`tequila-loader32` one.

Sanity-checked the hard way, twice (both printed their predicted
sentinel correctly before the separate, unrelated crash described
above, and were reverted): (1) removed `VariantClear`'s own real
`VT_EMPTY` reset entirely — failed with exactly `0xDEAD0009`, the
fixture's own sentinel for that exact step; (2) corrupted a
freshly-allocated `BSTR`'s own length-prefix write (`byte_len as u32 +
1`) — failed with exactly `0xDEAD0002`, the fixture's own sentinel for
the first length-prefix check. Both reverted after confirming.

`tequila-loader32` gained 1 more test (30, was 29). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 574
passed, 1 ignored, every run (5 repeats of this specific test alone,
also clean). `cargo clippy -p tequila-loader32 --all-targets`: no new
warnings (the same three pre-existing ones, in `tequila-pe`,
untouched).

Not done, still: `VT_DISPATCH`/`VT_UNKNOWN` reference counting,
`VT_SAFEARRAY`/`VT_ARRAY` destruction, and `VT_RECORD` in `VariantClear`/
`VariantCopy`; `VariantChangeType` (real type coercion rules, not
attempted); the eight real `SafeArray*` imports the installer's own
list also names; `VARIANT_ValidateType`'s own real type-validity check
(every one of these six always "succeeds"); no last-error integration
on any failure path; the `tequila-abi32` mmap/munmap-volume-during-
excursion finding above, flagged for its own dedicated investigation;
`LoadLibraryA`/`LoadLibraryW`/`LoadLibraryExW`; the whole `user32.dll`/
`advapi32.dll` surface (still entirely unbound); and everything else a
real application beyond this handful of fixtures would actually call.

## Follow-up on the mmap/munmap-volume SIGSEGV finding: narrowed further, not yet root-caused

Spent real time trying to actually reproduce the previous entry's
finding at the `tequila-abi32` layer in isolation, rather than leave
it as a guess. Built a throwaway test (in `tequila-abi32`'s own
`tests.rs`, never committed) doing the *exact* same shape: a `Gate`
whose handler performs 8 raw `mmap(MAP_32BIT)`/`munmap` cycles, called
through a real `call32_catching_faults` excursion, followed by a
deliberately-wrong assertion on an otherwise-correct result — the
same recipe that reliably crashes in `tequila-loader32`. It did
**not** crash, not even once, run standalone or as part of that
crate's whole suite (so "leaked state from other tests sharing the
process" isn't the trigger either, since `tequila-loader32`'s own
reproduction already happens with a test-name filter limiting the
process to that one test alone).

So the bug needs more than "`call32_catching_faults` plus enough
`mmap`/`munmap` churn" by itself — it needs something specific to
`tequila-loader32`'s own, larger compiled test binary, or to
`load_and_run_with_imports`'s own fuller setup (a real image mapping,
a real stack mapping, relocations, section-protection changes, six
registered gates whether called or not) that this smaller, standalone
`tequila-abi32` probe never replicated. `tequila-abi32`'s own
`trampoline.rs` (`test_support` module, predates this investigation)
already documents a closely-related, previously-discovered fact worth
connecting here: real `MAP_32BIT` address space availability was
"observed directly: a few dozen kilobytes in some release-mode test
runs, over a gigabyte in others, on the same machine" — already
layout-sensitive enough that `tequila-abi32`'s own tests needed a
tracked-allocation-plus-cleanup scheme to stop leaking into each
other. `tequila-loader32`'s tests have no equivalent safeguard at all
today. Whether constrained/fragmented low address space is really
this crash's own mechanism (as opposed to, say, something in the
`backtrace`/`libunwind` crate's own behavior under an unusual map
layout) is still not proven — only strongly suggested by everything
ruled out so far plus this one, real, pre-existing precedent.

Not done: actually reproducing this with a debugger or `strace`
attached to see the last few syscalls and the real faulting address
before the crash; deciding whether `tequila-loader32`'s tests need
`tequila-abi32`'s own tracked-allocation-and-cleanup pattern regardless
of this specific bug (arguably a good idea either way, independent of
ever fully explaining this); actually fixing whatever the root cause
turns out to be. Still flagged as real, still not blocking anything
shipped so far, since it is only ever reachable by a test that is
already failing.

## Back-ported the real MultiByteToWideChar CP_UTF8 decode to tequila-runtime's own sibling binding

A prior entry found and fixed a real `CP_UTF8` multi-byte decoding gap
while porting `tequila-loader32`'s own `MultiByteToWideChar` binding,
but deliberately left `tequila-runtime`'s existing, already-shipped
sibling binding (`behaviors/version.rs`'s `TEXT.ANSI_TO_WIDE`) with
the gap, flagging it for its own increment. That binding decoded every
code page's bytes identically - one byte, one Unicode scalar (Latin-1)
- even under `CP_UTF8` (`65001`), silently corrupting any real
multi-byte UTF-8 input (e.g. the two real UTF-8 bytes for "é" would
wrongly decode as two separate code points instead of collapsing to
one).

`behaviors/guest.rs`'s own `read_ansi` is a genuinely shared, correctly
documented utility - most of its callers have no code page of their
own to go by, so Latin-1 is the right approximation for them, and
touching its own definition would have quietly changed their behavior
too. Instead, factored its raw-byte read out as `read_ansi_bytes`
(`read_ansi` now just decodes *that* as Latin-1), and had `TEXT.ANSI_
TO_WIDE`'s own two read paths (the NUL-terminated count-`-1` case and
the explicit-byte-count case) call the new raw version and decode with
real `String::from_utf8_lossy` specifically when `code_page == 65001`,
leaving every other code page's existing Latin-1-shaped behavior
untouched.

New fixture `entry_multibyte_utf8.c`, in `tests/pe` (this crate's own,
separate fixture directory from `tequila-loader32`'s `tests/pe32`):
calls the real, bound `MultiByteToWideChar` with `CP_UTF8` on "caf\xC3
\xA9" ("café"), both NUL-terminated and with an explicit byte count,
checking the real decoded UTF-16 units. Sanity-checked the hard way:
reverted the NUL-terminated path back to byte-wise decode and
confirmed it failed at exactly the predicted check (the fixture's own
`written == 5` assertion, since byte-wise decoding reads 6 units where
real UTF-8 decoding reads 5) - then restored it.

A genuinely separate, real finding surfaced while building this
fixture: this machine's installed MinGW-w64/binutils produces
different bytes than whatever built the fixtures already committed
under `tests/pe` - running `tools/build-pe-fixtures.sh` as-is both
changed several existing, unrelated fixtures' own compiled output
(confirmed via `git diff`, then reverted - those fixtures' own C
sources are untouched, only this machine's own toolchain differs) and
outright failed linking `entry_crt_exit` (`-lmsvcrt`, undefined
reference to `atexit`) partway through the whole-directory loop. Not
investigated further or fixed here - out of scope, and risky to touch
broadly without first confirming nothing downstream depends on the
exact bytes of the currently-committed fixtures. Built this one new
fixture with a standalone, equivalent compiler invocation instead of
running the whole script, and hand-verified its own `.imports` file
against a direct `objdump -p` rather than trust the script's own `awk`
step (which also turned out to disagree with this objdump's own output
format - a second, related symptom of the same toolchain drift, not
independently chased further).

`tequila-runtime` gained 1 more test (167, was 166). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 575
passed, 1 ignored (up from 574), every run. `cargo clippy -p tequila-
runtime --all-targets`: no new warnings near anything touched here (the
pre-existing ones are all elsewhere, unrelated to this change).

Not done: the toolchain-drift finding above, worth a dedicated look
before anyone next needs to regenerate `tests/pe`'s fixtures in bulk;
every other `A`-suffixed import still approximated as Latin-1
regardless of the guest's real active code page (a far bigger,
separate undertaking - real code-page-aware decoding, not just
`CP_UTF8`); everything else this log's own running "not done" list
already names.

## ADVAPI32.dll: RegOpenKeyExW/RegQueryValueExW/RegCloseKey, tequila-loader32's second real module

The real installer's own `ADVAPI32.dll` imports split into two
clusters: three plain registry functions, and ten SID/token/security
descriptor functions (`AllocateAndInitializeSid`,
`ConvertStringSecurityDescriptorToSecurityDescriptorW`,
`OpenProcessToken`, and the rest) for a much later increment. Bound
the registry three - the real installer's *only* registry imports,
all read-only; it never calls `RegCreateKeyExW` or any
`RegSetValueEx*`.

This loader has no real Windows/Wine registry of its own to read from
- unlike every binding so far, there was no genuine system behavior to
fall back on for an unseeded key. Confirmed against Wine's own
`dlls/kernelbase/registry.c` that this is itself real, honest Windows
behavior: a key nobody created really does fail with
`ERROR_FILE_NOT_FOUND` on a real, fresh system, not a special case
this loader invented. `bind_standard_registry` returns a new
`RegistrySeed` handle a caller - today, only a test; maybe eventually
a real host handing this loader an actual Wine prefix's registry
contents - uses to make specific keys and values real before running
a guest, through `RegistrySeed::set_value`.

Confirmed directly in Wine's source, not assumed: the five predefined
roots (`HKEY_CLASSES_ROOT`/`_CURRENT_USER`/`_LOCAL_MACHINE`/`_USERS`/
`_CURRENT_CONFIG`) are never real handles - opening one with an empty
subkey name returns the same value back without a real open
(`RegOpenKeyExW`'s own early special case), and closing one is a
no-op `ERROR_SUCCESS` that never touches the handle table at all
(`RegCloseKey`'s own `hkey >= (HKEY)0x80000000` check) - only a
genuine handle this loader itself allocated is ever really removed,
so closing it twice is a real, detectable `ERROR_INVALID_HANDLE` the
second time. `RegQueryValueExW`'s own easy-to-miss real detail,
confirmed the same way: a destination buffer too small for the real
value still writes the real type and the real required size back
through `lpType`/`lpcbData` before returning `ERROR_MORE_DATA` - only
a value that genuinely does not exist leaves both untouched. Key and
value names are matched case-insensitively, real Windows's own
documented registry behavior.

New fixture `entry_registry32.c`: the Rust test seeds
`HKEY_CURRENT_USER\Software\Tequila`'s `Version` (`REG_SZ`, `"1.0"`)
before running it; the fixture opens `HKEY_CURRENT_USER` itself with
an empty name, fails to open an unseeded key, opens the seeded one,
queries its value three ways (size-query, too-small buffer,
correctly-sized buffer), fails on a missing value name, and exercises
`RegCloseKey`'s three cases (a real handle, a predefined root, a
`NULL` handle) including the double-close failure. Sanity-checked the
hard way, twice: removed `RegQueryValueExW`'s own type/size write-back
on the overflow path (failed at exactly the predicted check); made
`RegCloseKey` stop actually removing a handle from the table (failed
at exactly the predicted double-close check). Both reverted after
confirming.

`tequila-loader32` gained 1 more test (31, was 30). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 576
passed, 1 ignored (up from 575), every run. `cargo clippy -p tequila-
loader32 --all-targets`: no new warnings (the same three pre-existing
ones, in `tequila-pe`, untouched).

Not done: the ten SID/token/security-descriptor `ADVAPI32.dll`
imports the real installer also names; `RegCreateKeyExW`/
`RegSetValueExW`/`RegDeleteKeyW` (not in the real installer's own
import list, so not attempted here); real subkey enumeration
(`RegEnumKeyExW`/`RegEnumValueW` - this table tracks only plain
string paths, no real hierarchy walk); `comctl32.dll`'s
`InitCommonControls`, the real installer's only import from a fifth
module; `user32.dll`'s sixteen imports (a real message-loop-shaped
module, a much bigger undertaking); everything else this log's own
running "not done" list already names.

## A dozen of `kernel32.dll`'s remaining real imports: basic process/version/time queries

Picked a coherent cluster of the real installer's own still-unbound
`kernel32.dll` imports - the plain, self-contained, no-real-OS-
resource kind, as opposed to the much bigger undertakings this log
already flags separately (`CreateProcessW`, `LoadLibrary*`, the
locale/calendar cluster, `CreateThread` and its kin, `VirtualProtect`/
`VirtualQuery*`). `GetVersion`/`GetCurrentProcess`/`GetCurrentThread`/
`lstrlenW`/`LocalAlloc`/`LocalFree`/`Sleep`/`QueryPerformanceCounter`/
`QueryPerformanceFrequency`/`GetACP`/`GetLocalTime` - eleven of the
real installer's own imports, plus `GetVersionExW`, which the real
installer's own import table does not actually name but which is the
obvious, immediately-useful companion to `GetVersion` real code
commonly calls instead or as well.

`GetVersion` reports the exact same encoded Windows 10 22H2 build
(`10.0.19045`) `tequila-runtime`'s own, already-shipped sibling
binding (`behaviors/version.rs`) already committed to - ported, not
re-derived, so this loader never reports a different "real" Windows
version of itself than the 64-bit runtime does. `GetVersionExW`'s own
`OSVERSIONINFOEXW` field layout (the same for both its base and
extended sizes, `276`/`284` bytes) is ported the same way. Confirmed
directly in Wine's source, not assumed: `GetCurrentProcess`/
`GetCurrentThread` are real, documented pseudo handles -
`(HANDLE)~(ULONG_PTR)0`/`(HANDLE)~(ULONG_PTR)1` (`dlls/kernelbase/
process.c`/`thread.c`) - never real handles, so this loader does not
track them anywhere; `QueryPerformanceFrequency`'s fixed `10,000,000`
Hz, 100ns-tick convention (`dlls/ntdll/unix/sync.c`'s own
`TICKSPERSEC`), backed here by a real monotonic clock
(`std::time::Instant`). `LocalAlloc`/`LocalFree` reuse
`bind_standard_heap`'s own `mmap32bit`-per-allocation, by-address
`sizes` table approach - `LMEM_MOVEABLE` is not supported, every
block is really fixed, the overwhelmingly common real-world use (the
same simplification `tequila-runtime`'s own `LocalAlloc` binding
effectively makes by always going through its own fixed process
heap). `GetLocalTime` is this loader's first genuinely timezone-aware
binding - a real `libc::localtime_r` call, not UTC pretending to be
local - which needed adding `libc` as a real dependency of this
crate for the first time (previously avoided in favor of hand-
declared `extern "C"` one-liners for `gettid`/`write`/`read`/`open`;
`struct tm`'s own real layout has glibc-specific tail fields
(`tm_gmtoff`/`tm_zone`) not worth hand-declaring and risking a silent
layout bug, the same reasoning `tequila-abi32`'s own `Cargo.toml`
already gives for trusting this crate with `sigaction`/`siginfo_t`/
`ucontext_t`).

New fixture `entry_sysinfo32.c` covers all twelve functions,
including `GetVersionExW`'s own real rejection of a wrong
`dwOSVersionInfoSize`, `LocalAlloc`/`LocalFree` giving back real,
distinct, writable memory and a double free failing by returning the
pointer itself rather than crashing, and `QueryPerformanceCounter`
genuinely advancing across a real `Sleep`. `GetLocalTime`'s own check
is a real, honest range check (year/month/day/hour/minute/second
bounds) rather than an exact expected value, since this really is
asking the real clock what time it is right now. Sanity-checked the
hard way, twice: made `LocalFree` stop distinguishing a real free
from an unknown address (failed at exactly the predicted double-free
check); corrupted `GetVersionExW`'s own `wProductType` write (failed
at exactly the predicted check). Both reverted after confirming.

`tequila-loader32` gained 1 more test (32, was 31). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 577
passed, 1 ignored (up from 576), every run; the new test alone
repeated 5 more times standalone to rule out any timing flakiness
from the real `Sleep`/`QueryPerformanceCounter` check, all clean.
`cargo clippy -p tequila-loader32 --all-targets`: no new warnings
(the same three pre-existing ones, in `tequila-pe`, untouched).

Not done: the rest of `kernel32.dll`'s own still-unbound real
imports - file/volume info (`GetFullPathNameW`, `GetFileAttributesW`,
`FindFirstFileW`/`FindClose`, `GetVolumeInformationW`, ...), process/
thread creation and control (`CreateProcessW`, `CreateThread`, `Tls*`,
`CreateEventW`/`SetEvent`/`WaitForSingleObject`, ...), dynamic loading
(`LoadLibraryA`/`W`/`ExW`/`FreeLibrary`), exception plumbing
(`RaiseException`, `UnhandledExceptionFilter`), and a large locale/
calendar/version-comparison cluster (`CompareStringW`/
`CompareStringOrdinal`, `LCMapStringW`, `GetLocaleInfoW`,
`VerifyVersionInfoW`/`VerSetConditionMask`, `GetDateFormatW`, ...) -
every one of these is a materially bigger undertaking than this
entry's own cluster, each worth its own increment; everything else
this log's own running "not done" list already names.

## VirtualProtect: extending bind_standard_heap's own tracking table to cover real protection, not just length

Picked `VirtualProtect` next - one of `kernel32.dll`'s remaining real
imports, and a natural extension of `bind_standard_heap`'s existing
`VirtualAlloc`/`VirtualFree` tracking rather than a new, separate
table: confirmed against Wine's own `dlls/kernelbase/memory.c` that
real `VirtualProtect` is itself just a thin wrapper
(`VirtualProtectEx` → `NtProtectVirtualMemory`), so a real `mprotect32`
on the same tracked mapping is the right, honest implementation here
too, not a separate concept.

`lpflOldProtect` is a real, readable value a guest can genuinely act
on afterward (real installers' own runtime support code does, e.g.
before a CPU-feature probe that deliberately writes to executable
memory) - not a placeholder - which meant `sizes`' own value type
had to grow from a bare length to `(length, current Win32 protection)`
for every caller already sharing that table (`VirtualAlloc`/
`VirtualFree`/`HeapAlloc`/`HeapFree`, all updated to carry the extra
field even though only `VirtualProtect` itself reads it back).
Deliberately scoped to whole tracked regions only: `VirtualProtect`
on a `HeapAlloc`'d block is not supported (nothing this loader's own
fixtures need calls it there, and real Windows would refuse a
sub-region spanning more than one real allocation anyway - the same
constraint this binding enforces by requiring `dwSize` fit within the
one region `lpAddress` itself names, not attempting a real partial
re-protection within a larger mapping).

New fixture `entry_virtualprotect32.c`: protects a real `VirtualAlloc`'d
page to `PAGE_READONLY`, checks the real previous protection came
back correctly and the page's own data survived the change
unmodified, protects it back to `PAGE_READWRITE` (reporting
`PAGE_READONLY` as the old value this time, so `VirtualFree` can run
safely afterward), then checks two failure paths: a request larger
than the tracked region's own real size, and an address this loader
never handed out. Sanity-checked the hard way, twice: swapped
`lpflOldProtect`'s write-back to report the *new* protection instead
of the old one (failed at exactly the predicted check); removed the
oversized-request guard entirely (failed at exactly the predicted
check too - and usefully confirmed this guard is the only thing
stopping a too-large `VirtualProtect` request from reaching
`mprotect32` with a range extending into unrelated, adjacent memory
this loader never tracked at all). Both reverted after confirming.

`tequila-loader32` gained 1 more test (33, was 32). `cargo test
--workspace`, debug and release, repeated, serial and parallel: 578
passed, 1 ignored (up from 577), every run. `cargo clippy -p tequila-
loader32 --all-targets`: no new warnings (the same three pre-existing
ones, in `tequila-pe`, untouched; one new one of this entry's own,
a doc-comment markdown list item clippy misread as unindented,
fixed by rewording rather than suppressing).

Not done: `VirtualQuery`/`VirtualQueryEx` (also real installer
imports, deliberately deferred - the "address not in this loader's
own tracked table" case needs a real design decision about what a
free/unallocated region honestly looks like here, a bigger question
than this entry's own scope); everything else this log's own running
"not done" list already names.

## HeapCreate/HeapDestroy, GetExitCodeProcess, and comctl32.dll's InitCommonControls - three small, well-scoped real imports

Picked three unrelated-but-small real installer imports rather than
one bigger cluster: `HeapCreate`/`HeapDestroy` (a natural extension
of `bind_standard_heap`'s existing state), `GetExitCodeProcess` (a
natural extension of `bind_standard_system_info`'s existing pseudo-
handle bindings), and `comctl32.dll`'s `InitCommonControls` (this
loader's fifth real module, and the only import that module's own
real installer import list names at all).

`HeapCreate` hands out a fresh, unique, opaque handle, distinct from
`GetProcessHeap`'s own fixed `1` - with no real per-heap footprint of
its own, since `HeapAlloc`/`HeapFree` already ignore *which* heap
handle they're given either way (an honest simplification already
established, not a new one). `HeapDestroy` fails on any handle not
still live in its own tracked set - which, with no special case at
all, already covers a genuine double-destroy, a bogus handle, *and*
the process heap's own fixed `1` (since that value is never inserted
into the tracked set in the first place) - a real finding from this
entry's own first hard-way check: an explicit `if handle ==
PROCESS_HEAP` guard was written first, confirmed against Wine's own
`RtlDestroyHeap` call, then found to be pure redundancy once actually
sanity-checked the hard way (removing it changed nothing - the test
still passed, for the right underlying reason), so it was removed
rather than kept as dead weight; a *second* hard-way check, on the
double-destroy path specifically, did fail at exactly the predicted
sentinel, confirming that check is the one actually load-bearing.

`GetExitCodeProcess` reports real Windows's own `STILL_ACTIVE` =
`STATUS_PENDING` = `0x103` (confirmed against Wine's
`minwinbase.h`) for `GetCurrentProcess`'s own pseudo handle - the one
case this loader can answer honestly, since it is still running
whenever this binding itself runs - and fails on any other handle, a
genuine gap (no other real process is ever tracked here at all; this
loader still does not bind `CreateProcessW`). `InitCommonControls` is
a real, genuine no-op: its only real effect on real Windows is
registering comctl32's own built-in window classes with the
process's window-class table, and this loader has no window-class
table, nor a window manager at all, to register anything with.

Two new fixtures: `entry_heapcreate32.c` (covers both bindings
together, plus the double-destroy and process-heap-refusal paths)
and `entry_comctl32.c` (this loader's simplest fixture yet - nothing
to check beyond the import resolving and control returning). Sanity-
checked the hard way twice more beyond the redundant-guard finding
above: broke `GetExitCodeProcess`'s `STILL_ACTIVE` write-back (failed
at exactly the predicted check, reverted).

`tequila-loader32` gained 2 more tests (35, was 33). `cargo test
--workspace`, debug and release, serial and parallel: 580 passed, 1
ignored (up from 578), every run. `cargo clippy -p tequila-loader32
--all-targets`: no new warnings.

Not done: `VirtualQuery`/`VirtualQueryEx` (still deferred, see above);
the ten SID/token/security-descriptor `ADVAPI32.dll` imports;
`user32.dll`'s sixteen imports; the rest of `kernel32.dll`'s own
still-unbound imports (`CreateProcessW`, dynamic loading via
`LoadLibrary*`, the locale/calendar cluster, file/volume info); the
still-unresolved mmap/munmap-volume SIGSEGV root cause; everything
else this log's own running "not done" list already names.

## TlsGetValue/TlsSetValue and a no-real-threading-to-speak-of cluster: GetThreadPriority/SetThreadPriority/SwitchToThread

Picked two more small, self-contained `kernel32.dll` clusters: dynamic
TLS (`TlsGetValue`/`TlsSetValue`), and a "thread APIs that need no
real second thread" cluster (`GetThreadPriority`/`SetThreadPriority`/
`SwitchToThread`) - both avoid the bigger, still-deferred questions
(`CreateProcessW`, real `CreateThread`, file/volume namespace design).

TLS: modeled as one flat `index -> u32` table rather than real
Windows's own two-tier `TEB.TlsSlots[64]` + dynamically-grown
`TlsExpansionSlots` design, since nothing observable here depends on
which tier an index falls in - but bounded by the *same real total*
(`64 + 1024` = 1088, confirmed against Wine's own `winnt.h`/
`winternl.h`: `TLS_MINIMUM_AVAILABLE` plus `8 * sizeof(PEB.
TlsExpansionBitmapBits)`), not an unbounded table, since an index at
or past that real boundary genuinely fails on real Windows too.
Noticed, while confirming this: the real installer's own import
table names `TlsGetValue`/`TlsSetValue` but never `TlsAlloc`/
`TlsFree` - consistent with the real design, where low slot indices
are always valid even without ever allocating them, since the TEB's
fixed array already exists and starts zeroed.

Thread priority: one real scalar tracked for `GetCurrentThread`'s own
pseudo handle - the only thread this loader has any concept of at
all (`CreateThread` is not bound) - with real `THREAD_PRIORITY_
NORMAL` (`0`) and `THREAD_PRIORITY_ERROR_RETURN` (`0x7FFFFFFF`)
confirmed against Wine's `winbase.h`. `SwitchToThread` genuinely
calls the host's own yield, but always honestly reports `0`
(`STATUS_NO_YIELD_PERFORMED`'s own real meaning): there is never
another guest thread here to yield to, a true fact about this
loader's own execution model, not a guessed simplification standing
in for one it can't actually check.

Two new fixtures, `entry_tlsapi32.c` and `entry_threadprio32.c`.
Sanity-checked the hard way twice: moved the TLS boundary by one slot
(failed at exactly the predicted check); made `SwitchToThread` claim
success (failed at exactly the predicted check too, on the one
assertion this loader's own honest "never yields to anything" fact
makes checkable at all). Both reverted after confirming.

`tequila-loader32` gained 2 more tests (37, was 35). `cargo test
--workspace`, debug and release, serial and parallel: 582 passed, 1
ignored (up from 580), every run. `cargo clippy -p tequila-loader32
--all-targets`: no new warnings (one new one of this entry's own,
another doc-comment markdown-list misread, fixed by rewording).

Not done: `VirtualQuery`/`VirtualQueryEx`; the ten SID/token/
security-descriptor `ADVAPI32.dll` imports; `user32.dll`'s sixteen
imports; the rest of `kernel32.dll`'s own still-unbound imports
(`CreateProcessW`, real `CreateThread`, dynamic loading via
`LoadLibrary*`, the locale/calendar cluster, file/volume info); the
still-unresolved mmap/munmap-volume SIGSEGV root cause; everything
else this log's own running "not done" list already names.

## Versioning now tracks the development plan's own phases (docs/VERSIONING.md)

At the user's request: releases now track `TEQUILA_DEVELOPMENT_
PLAN_v0.1.md`'s own 22 numbered phases (0 through 21), not API-count or
commit history. Minor version `N` means phases `0` through `N-1` have
each met their own documented Exit Criteria; `1.0.0` means all 22 have
- the whole plan realized. Bugs and regressions after that point are
what `1.0.1`, `1.0.2`, etc. are for, same as any other project's patch
releases, not new phase-level capability.

Wrote `docs/VERSIONING.md`, which records the policy and this first
baseline assessment: phases 0-10 (repository/lab through Basic GUI) are
judged done, on the evidence `docs/ARCHITECTURE.md` and the crates/tests
it describes already give - real PE execution, the Win64 ABI, the
import/behavior resolver pattern, a real core runtime (memory, heaps,
handles, TLS, critical sections, CRT), host abstraction, a real
filesystem namespace and registry interface, and real independently-
developed Win32 GUI applications (Wine's own Minesweeper and clock, a
MinGW-built drawing program) running correctly. Phase 11 (Windows
Behavioral Oracle) is explicitly *not* credited: `lab/oracle/README.md`
itself says "There is no Windows column yet," and `tests/differential/
README.md` is a placeholder - no automatic, CI-capable Windows-vs-
Tequila comparison exists yet. Phases 12-13 have real partial progress
(RootsMagic's own documented generic root-cause fixes come close to
Phase 13's bar) but are deliberately left uncredited in this first pass,
rather than guessed generously, pending a more careful future
reassessment.

Bumped the workspace version from `0.2.2` straight to `0.11.0` to match
- not a gradual climb through nine releases this session, since the
underlying capability those phases describe was already real, just
not numbered this way before now. `cargo build --workspace`/`cargo test
--workspace`: 582 passed, 1 ignored, same 3 pre-existing warnings,
confirming the bump itself changed nothing behaviorally.

Not done: reassessing phases 11-13 more carefully once there is reason
to (a real Windows-VM oracle wired up, or a deliberate audit of the
application corpus's own breadth); everything else this log's own
running "not done" list already names.

## GetSystemInfo: real CPUID, not a guessed processor identity

Picked `kernel32.dll`'s `GetSystemInfo` next - a real installer import,
self-contained, no filesystem/locale design question attached. Real
Windows's own field layout and values confirmed against Wine's
`dlls/kernelbase/memory.c` (`fill_system_info`) and `dlls/ntdll/unix/
system.c`/`virtual.c`: `wProcessorArchitecture` =
`PROCESSOR_ARCHITECTURE_INTEL` (`0`, since this is genuinely 32-bit
x86 code running, never WOW64); `dwPageSize` = this loader's own
existing `PAGE_SIZE`; `lpMinimumApplicationAddress` = `0x10000`,
`dwAllocationGranularity` = `0x10000` (both confirmed against Wine's
`virtual.c`); `lpMaximumApplicationAddress` = `0x7FFEFFFF`, the
well-documented real Windows 32-bit, non-large-address-aware ceiling.

`wProcessorLevel`/`wProcessorRevision`/`dwProcessorType` are not
guessed: real CPUID leaf 1 (`std::arch::x86_64::__cpuid`, a safe,
stable intrinsic already precedented in this workspace via
`tequila-abi32`'s own `fsgsbase_available`), decoded with the exact
same bit layout Wine's own `dlls/ntdll/unix/system.c` uses to fill
`SYSTEM_CPU_INFORMATION` from real CPUID, then mapped through real
Windows's own exact `dwProcessorType` switch (family 3/4 -> the real
386/486 constants, everything else -> `PENTIUM`) - not collapsed to a
single hardcoded value in advance, even though no CPU built after
1995 will ever hit the first two branches. `dwNumberOfProcessors`/
`dwActiveProcessorMask` come from the real host via `std::thread::
available_parallelism`, not an invented fixed count.

New fixture `entry_getsysteminfo32.c`, confirming `sizeof(SYSTEM_INFO)
== 36` on this loader's own 32-bit struct layout first, then every
field above. Sanity-checked the hard way twice: moved
`lpMaximumApplicationAddress` by one bit (failed at exactly the
predicted check); zeroed the active-processor mask (failed at exactly
the predicted check too). Both reverted after confirming.

`tequila-loader32` gained 1 more test (38, was 37). `cargo test
--workspace`, debug and release, serial and parallel: 583 passed, 1
ignored (up from 582), every run. `cargo clippy -p tequila-loader32
--all-targets`: no new warnings (one caught and fixed along the way -
an unnecessary `unsafe` block around `__cpuid`, which is itself a
safe intrinsic).

Not done: `VirtualQuery`/`VirtualQueryEx`; the ten SID/token/
security-descriptor `ADVAPI32.dll` imports; `user32.dll`'s sixteen
imports; the rest of `kernel32.dll`'s own still-unbound imports
(`CreateProcessW`, real `CreateThread`, dynamic loading via
`LoadLibrary*`, the locale/calendar cluster, file/volume info,
`GetCommandLineW`/`GetStartupInfoW` - both need a real decision about
what this loader's own "command line"/"startup info" honestly is,
since nothing currently threads guest argv through
`load_and_run_with_imports` at all); the still-unresolved mmap/munmap-
volume SIGSEGV root cause; everything else this log's own running
"not done" list already names.
