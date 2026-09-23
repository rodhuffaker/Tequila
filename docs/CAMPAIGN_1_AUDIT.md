# Campaign 1 Architecture Audit

`TEQUILA_DEVELOPMENT_PLAN_v0.1.md` §26 asks for a deliberate architecture
audit after Campaign 1 (TQ0–TQ18) and before Campaign 2's GUI work, and
names eight questions it must answer. This is that audit: each question
below is answered against the code as it stands after TQ18, with file
references rather than impressions. Where the plan's own final
qualification checklist overlaps, it is folded in at the end rather than
repeated as a separate pass.

## 1. Has Linux-specific behavior leaked into the core?

No. `libc`, `cfg(target_os)`, and direct syscalls appear only in
`tequila-host-linux`, exactly where the architecture (`docs/ARCHITECTURE.md`
"Host Abstraction") says they belong. Every other crate reaches the host
only through the `Host`/`HostMemory`/`HostFiles` traits (`tequila-host`).

The one exception is test-only: `tequila-loader/src/tests.rs` reads
`/proc/self/maps` to check a mapped page's protection bits independently of
the code under test, the same principle already used elsewhere (checking
the parser's import table against `objdump`, `tests/pe/README.md`). It is
`#[cfg(test)]`, confined to one assertion, and does not run in the runtime;
it is a deliberate independent check, not a leak.

## 2. Are Windows DLL names becoming Tequila's internal architecture?

No. Every source file under `crates/tequila-runtime/src/behaviors/` is
named for a behavior area (`file.rs`, `heap.rs`, `handle.rs`, `sync.rs`,
`thread.rs`...), not a DLL. Grepping the runtime for `kernel32`/`user32`
turns up exactly two kinds of hits: the symbol tables passed to
`Registry::register` (`registry.rs:132`, e.g. `behaviors/file.rs:38`), which
is the documented ABI boundary where DLL names are supposed to live, and
trace/test assertions on the recorded `arguments.symbol` field, which
exists so a human can see what a behavior was reached through — not
something internal logic branches on. Internally, everything is a behavior
identifier (`FILE.CREATE`, `PROCESS.COMMAND_LINE.GET`, ...); `resolve()` in
`imports.rs` never inspects a DLL name to decide *what to do*, only *whom
to ask*.

## 3. Are application-specific hacks appearing?

No. There is no application or executable name referenced anywhere in
`tequila-runtime`, `tequila-loader` or `tequila-fs` outside test fixtures
(which name their own `.exe`/`.dll` fixtures, not real applications). A
grep for `TODO`/`FIXME`/`HACK` across every crate's `src/` is empty. Every
behavior added so far (TQ10 through TQ18) was general — a Windows function,
not a workaround for one program — matching the constitution's "an
application-specific workaround is evidence of an undiscovered behavioral
requirement." This has not yet been tested under real pressure: no target
application has been run yet (DCD, and the exceptions it warns about in
`docs/DCD.md` §"Promotion Gate", start in Campaign 3+).

## 4. Is unsafe Rust escaping the ABI/memory boundary?

No, with good discipline. `unsafe` outside `tequila-abi` (whose entire job
is the register-preserving ABI dispatcher) appears in exactly three places,
each carrying a `// Safety:` comment tying it to an invariant established
just before it:

- `tequila-runtime/src/entry.rs:134,278,334` — `call_on_stack`, transferring
  control to guest machine code. This *is* the ABI boundary (TQ6); the
  comment cites `check_runnable`/`check_loadable` and the guest stack's
  guard page.
- `tequila-runtime/src/behaviors/thread.rs:358-364` — `spawn_erased`
  transmutes a borrowed closure's lifetime to `'static` so a guest thread
  can run on a real host thread. The safety comment states the actual
  invariant (the borrow is only sound until the process ends, and
  `ProcessState::end_process` is what makes that hold) rather than asserting
  safety by fiat.
- `tequila-memory/src/region.rs` (`write_at`/`zero_at`/`read_at`) — raw
  pointer writes into a `MappedRegion`, gated by a preceding `bounds_check`
  and scoped to a range the region owns exclusively.

`tequila-memory/src/space.rs`'s remaining `unsafe` calls are all
`host.release(...)`, whose safety contract lives on the trait
(`tequila-host/src/lib.rs:62`), and are called at exactly the points that
own the reservation being released.

`tequila-host-linux` has proportionally less inline `// Safety:` commentary
per `unsafe` block than the crates above (its libc calls are short,
standard wrappers — `mmap`, `mprotect`, `read`, `fstat` — whose contracts
are the well-known libc ones). That is acceptable for the designated escape
hatch, but worth naming: the boundary crates hold the discipline; the
backend crate is where it would first erode if it ever did.

## 5. Can every important runtime decision be explained through telemetry?

Mostly, with one documented exception. There is no stray `println!`/
`eprintln!`/`dbg!` in any non-test source file in `tequila-runtime`,
`tequila-loader`, `tequila-memory` or `tequila-objects` — every decision
that isn't silent goes through the `FlightRecorder`. `docs/BEHAVIOR_MODEL.md`
describes the event chain (`IMAGE.MAP` → `IMPORT.BIND` → `STACK.CREATE` →
`ENTRY.CALL` → one event per behavior, each attributed to its calling
thread and parent call → `ENTRY.RETURN`), and this audit's own review of
`imports.rs`/`state.rs` confirms the implementation matches the
description, including caller module/RVA attribution and telemetry for
what the object layer did underneath a call.

The known exception, already recorded in `docs/BEHAVIOR_LEDGER.md` under
"Open": a guest that touches unmapped memory itself takes the *host
process* down with `SIGSEGV`, with no `EXCEPTION_ACCESS_VIOLATION` event
first, because there is no guest-fault trap or SEH yet. This is an honest
gap, not a hidden one, but it means the flight recorder's own promise (a
crash still leaves a record of what was executing) does not yet hold for
guest-caused faults, only for Tequila's own errors.

## 6. Can behavior be compared experimentally against Windows?

Not yet, and this is the campaign's single largest structural risk, though
an acknowledged one rather than a surprise. TQ12 ("Windows/Tequila
Behavioral Comparison") does not appear in the commit history between TQ11
and TQ13 — it was explicitly deferred, as `docs/BEHAVIOR_LEDGER.md` states
plainly: "No reference Windows exists yet, so nothing here is
WINDOWS_OBSERVED... The first job of the Windows oracle (TQ12, deferred
until a Windows VM exists) is to turn these into observations." Every one
of the 61 registered behaviors is currently `DOCUMENTED` or `INFERRED`;
none is `WINDOWS_OBSERVED`.

The *mechanism* for comparison exists and works, waiting only on a VM:
`lab/probes/observe_handles.c` and `observe_memory.c` are real programs
that run unmodified on Tequila today (`tools/build-lab-probes.sh`,
exercised by `crates/tequila-cli/tests/run.rs`'s
`observation_probes_run_to_completion_when_built`) and record
`key=0xvalue` lines Tequila currently answers
(`lab/oracle/tequila/observe_*.txt`, via
`tools/record-tequila-probes.sh`). `lab/oracle/README.md` describes the
diff step precisely: run the same probes on a real Windows VM, record next
to Tequila's answers, and every differing line is a behavioral difference
to fix, every line only Windows answered an `INFERRED` entry to upgrade.
Nothing here needs building before Campaign 3; it needs a Windows VM and
someone to run it.

## 7. Is the behavioral vocabulary proving useful?

Yes. It compresses rather than mirrors: 61 distinct behavior identifiers
(counting `pub const` declarations whose value is a dotted behavior name
across `behaviors/*.rs`) stand behind more Windows entry points than that
once aliases are counted. A single `Registry::register` call already binds
one behavior under several DLL names at once (`PROCESS.EXIT` answers
`ExitProcess` imported from either `kernel32.dll` or `kernelbase.dll` in
one registration, `registry.rs`'s whole reason for taking a `dlls: &[&str]`
rather than one name), and several behaviors additionally register twice
for ANSI and Wide spellings of the same idea — `FILE.CREATE` for
`CreateFileA`/`CreateFileW`, `PROCESS.COMMAND_LINE.GET` (TQ18) for
`GetCommandLineA`/`GetCommandLineW`. The vocabulary also grew exactly as
the plan asked —
one area at a time, as an application needed it (TQ10 process exit, TQ14
memory/heap, TQ15 handles, TQ16 files, TQ17 threads/waits, TQ18 command
line) — never speculatively ahead of a concrete need. `docs/BEHAVIOR_MODEL.md`
was updated at each step to describe the new area in its own terms
(`OBJECT.CREATE`, `HANDLE.TABLE.INSERT`, `THREAD.START`, ...), not in
Windows's.

## 8. Are we accidentally rebuilding Wine's architecture in Rust?

No. The specific things that make Wine's architecture what it is are
checked for directly and absent:

- **No prefix / fake Windows install.** `tequila_fs::Namespace` only knows
  drives it was explicitly told to map; there is no default `C:` tree, no
  synthesized `Windows` or `Program Files` directory
  (`docs/BEHAVIOR_LEDGER.md`: "Nothing else about a drive exists"). This is
  the constitution's own rule ("Applications are installed as applications,
  not miniature fake Windows installations") checked against the code, not
  just stated.
- **No builtin/native DLL override mechanism.** There is no per-DLL
  "builtin vs. native" table, no `winever`/version-selection concept, and no
  registry-hive emulation. A grep for these terms and for `wine` itself
  across every crate turns up nothing but one comment in `evidence.rs`
  citing Wine/ReactOS test suites as *research material* — exactly the role
  the constitution assigns them ("research material, not Tequila's
  architecture").
- **DLLs are not reimplemented as DLLs.** Application DLLs are loaded and
  executed as real PE modules (TQ13); *system* DLL exports are never
  reimplemented function-by-function behind a fake `kernel32.dll` — they
  are translated at the IAT boundary straight into behaviors (§2 above).
  There is no per-DLL internal state structure mirroring what a real
  `kernel32.dll` would keep.

## Campaign 1 Final Qualification, checked

The plan's twelve-point checklist (§26), against what exists now:

| # | Requirement | Status |
| - | --- | --- |
| 1 | Load under Linux without Wine | Met — `tequila-host-linux`, no Wine dependency anywhere |
| 2 | Map its PE image correctly | Met — TQ2/TQ4, `tequila-loader` |
| 3 | Apply required relocations | Met — TQ5, `relocated_image_computes_the_right_answer` |
| 4 | Execute real Windows x86-64 machine code | Met — TQ6/TQ7, `tequila-abi` |
| 5 | Resolve supported imports through the behavioral runtime | Met — TQ9, `imports.rs` |
| 6 | Exercise multiple Tequila behaviors | Met — `entry_threads.c` alone exercises ~10 |
| 7 | Perform observable useful work | Met — TQ18, `entry_cat.c` |
| 8 | Exit correctly | Met — exit codes verified across all fixtures |
| 9 | Produce a complete structured causal trace | Met, with the SIGSEGV gap noted in §5 |
| 10 | Match observable behavior against real Windows | **Not met** — blocked on a Windows VM; see §6 |
| 11 | Repeat successfully across a clean-run qualification set | Met — `results_are_identical_across_many_clean_runs` (25 runs × 7 fixtures) |
| 12 | Fail safely and diagnostically for malformed/unsupported cases | Met — `files_that_are_not_pe_images_are_refused_with_a_diagnostic`, `truncated_executables_are_refused_or_still_correct_never_a_crash` |

## Verdict

Eleven of twelve qualification items hold, and none of the eight audit
questions found an architectural correction to make — in particular, the
answer to §8 is no, so §26's instruction to correct the architecture before
proceeding does not trigger. The one open item (#10) is not a defect to
fix but infrastructure waiting on an external dependency (a Windows VM)
that is outside this codebase's control; the mechanism for it
(`lab/probes`, `lab/oracle`) is already built and already runs against
Tequila. Recommendation: proceed to Campaign 2 (environment and GUI), and
treat standing up the Windows oracle as a parallel, not blocking, priority
— every `INFERRED` entry in `docs/BEHAVIOR_LEDGER.md` is a candidate for
the first real comparison run.
