# The Windows Contract Database (proposed)

Not started. This records a design direction from outside this repository's
own development sessions, kept here so it is not lost and can be scoped into
the plan deliberately, rather than adopted piecemeal. Nothing described here
changes today's implementation or `docs/BEHAVIOR_MODEL.md`'s existing rule:
"do not attempt to design thousands of behaviors in advance."

## The problem it answers

Windows exposes a callable surface of enormous size — tens of thousands of
functions across Win32 (`kernel32`, `user32`, `gdi32`, ...), the Native API
(`ntdll`'s `Nt*`/`Zw*`), RTL (`Rtl*`) and the loader (`Ldr*`), plus the
structures, constants, flags and GUIDs those calls read and write. A real
program can call any of these levels directly — a binary that bypasses
`CreateThread` and calls `NtCreateThreadEx` itself is unremarkable — so
Tequila's import resolver needs to recognize far more than it will ever
implement. Today, an import with no registered behavior gets a stub that
records `IMPORT.UNRESOLVED` and names the bare DLL!function symbol
(`docs/BEHAVIOR_MODEL.md`, "Import Resolution"). That is enough to stop the
guest safely, but it tells a developer nothing about *what the call was for*.

## The proposal

Build a catalog — largely generated from Microsoft's public documentation and
the Windows SDK/WDK headers (`processthreadsapi.h`, `winbase.h`, `winnt.h`,
`synchapi.h`, `memoryapi.h`, `handleapi.h`, `securitybaseapi.h`, and their
kin), not hand-written — that records, for every callable interface Tequila
might ever be asked to run: its owning DLL(s), calling convention, parameter
list, return and last-error contract, the structures and constants it
touches, and which of Tequila's own canonical semantic operations it maps to.
This is a recognition database, separate from implementation status. An
interface can be fully cataloged with no behavior registered for it at all,
and the existing `IMPORT.UNRESOLVED` path becomes the place that catalog
entry is surfaced: instead of naming a bare symbol, Tequila can report the
call's documented purpose, its structures, and (eventually) which TQ-numbered
piece of work would give it a behavior.

A structure database sits alongside the function catalog for the same
reason: some of Windows' internal layout is now the effective ABI whether
Microsoft likes it or not (`TEB`+`0x30`/`0x60` are already load-bearing in
`ProcessState::install_thread_block`; `PEB`, `PEB_LDR_DATA` and
`RTL_USER_PROCESS_PARAMETERS` are the next layer many programs read
directly). Each structure's entry needs size, alignment, field offsets and
types per architecture and Windows version, not just a name.

## Consolidation: a large Level 1, a small Level 2

Windows repeats one underlying operation under many names because of
compatibility layering, not because there are many distinct operations:
`CreateThread`, `CreateRemoteThread`, `NtCreateThreadEx` and
`RtlCreateUserThread` are one thread-creation operation reached four ways;
`WaitForSingleObject`, `WaitForMultipleObjects` and their `Nt*` equivalents
are one wait operation with different call shapes. Tequila's own
`Registry::register` already proves the pattern works: several DLL names
already bind to one behavior (`PROCESS.EXIT` answers `ExitProcess` from
either `kernel32.dll` or `kernelbase.dll`), and `docs/CAMPAIGN_1_AUDIT.md`
(§7) found 61 behavior identifiers already standing behind more entry points
than that. The contract database generalizes this: it should record a large,
faithful Level 1 (every Windows-visible name Tequila should recognize) that
maps onto a comparatively small Level 2 (Tequila's own semantic operations,
in the spirit of the existing `MEMORY.ALLOCATE`, `WINDOW.CREATE`,
`THREAD.CREATE` vocabulary), which in turn asks for a small set of host
primitives.

This applies above kernel32/ntdll too. WinForms, MFC, VCL and raw Win32 all
eventually create the same `HWND`s through `user32`/`gdi32`; managed
frameworks (.NET's WinForms, WPF) and other language runtimes descend through
their own runtime into the same Windows entry points Tequila already
recognizes. Tequila does not need special cases for the framework on top —
only for the Windows-visible operations it eventually reaches.

**The one rule that must not be relaxed for this**: consolidate the
underlying mechanism, never merely because two calls look similar at a
glance. Each wrapper keeps its own quirks — argument validation, error
codes, ordering guarantees, version-specific behavior, observable side
effects — because that is exactly the kind of thing real applications end up
depending on (the constitution's existing principle that an
application-specific workaround signals an undiscovered behavioral
requirement, not a shortcut to take upstream of it).

## Relationship to existing plan phases

This is not Phase 15/16's persistent knowledge store
(`docs/DCD.md`/`TEQUILA_DEVELOPMENT_PLAN_v0.1.md` §19–20), which records
verified behavioral truth discovered through investigation. The contract
database is compiled ahead of time from Microsoft's own published contract,
independent of any investigation; DCD is what runs when the database says
"recognized" but nothing implements the behavior yet, or when documented
behavior turns out to be wrong.

## Status

Not scoped into a TQ number. Before starting, this needs its own concrete
plan: what the generation tooling ingests, what the record schema is, where
it lives (a crate, a data file, something `tequila-runtime`'s registry can
consult at build or run time), and how "recognized but unimplemented" should
surface in a trace and in `tequila run`'s own output.
