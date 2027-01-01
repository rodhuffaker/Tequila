# Versioning

Tequila's version tracks `TEQUILA_DEVELOPMENT_PLAN_v0.1.md`'s own numbered
phases (Phase 0 through Phase 21, 22 phases total), not API surface area or
commit count.

**Rule:** minor version `N` means phases `0` through `N-1` have each met
their own documented Exit Criteria. `1.0.0` means all 22 phases (`0`
through `21`) have - the full plan is realized. Patch versions, both
before and after `1.0.0`, cover everything that is not itself a phase
crossing: incremental capability within the current phase, and, once past
`1.0.0`, bug fixes and regressions (`1.0.1`, `1.0.2`, ...) rather than new
phase-level capability.

A phase only counts once its own Exit Criteria section is genuinely met,
not once work toward it has merely started. Partial, scaffolding-only
progress (a placeholder `README`, an empty crate, a design doc with no
working implementation behind it) does not count, even if it is visibly
present in the repository.

## Current baseline: 0.11.0 = phases 0-10 done

As of this policy's adoption, phases 0 through 10 are judged done on the
evidence in `docs/ARCHITECTURE.md` and the crates/tests it describes:

- **Phase 0** (Repository + Laboratory): `crates/`, `lab/{probes,oracle,
  research,corpus}`, `docs/` all exist and are in active use.
- **Phase 1** (Structured Observability): `tequila-observe` (event model +
  flight recorder) exists and is load-bearing.
- **Phase 2** (PE32+ Parser): `tequila-pe` parses real PE32/PE32+ images,
  validated against independent tooling throughout this project's history.
- **Phase 3** (PE Execution): `tequila-loader`/`tequila-runtime` map,
  relocate, and execute real independently-compiled PE images.
- **Phase 4** (Win64 ABI Boundary): `tequila-abi` implements the real
  Microsoft x64 calling convention, with SEH foundations (TQ61).
- **Phase 5** (Import/Behavior Resolver): the `Imports`/behavior-binding
  pattern used throughout `tequila-runtime` and `tequila-loader32` alike.
- **Phase 6** (Core Runtime): virtual memory, heaps, handles, objects,
  threads, TLS, critical sections, CRT, environment - all real and in use.
- **Phase 7** (Host Abstraction): `tequila-host`/`tequila-host-linux`, with
  a `DisplayHost` trait already split from Linux specifics.
- **Phase 8** (Filesystem Namespace): `tequila-fs`, drive-namespace mapping
  (TQ78) - real applications persist and retrieve data through it.
- **Phase 9** (Registry Interface): `tequila-registry` plus `advapi32`'s
  real registry behaviors - no copied Windows registry.
- **Phase 10** (Basic GUI): `tequila-window`/`tequila-gdi`, with real,
  independently-developed Win32 GUI applications (Wine's own Minesweeper
  and clock, a MinGW-built drawing program) running correctly.

**Phase 11** (Windows Behavioral Oracle) is explicitly *not* credited yet:
`lab/oracle/README.md` itself says "There is no Windows column yet," and
`tests/differential/README.md` is a placeholder. Automatic, CI-capable
Windows-vs-Tequila comparison does not exist yet, which is that phase's own
Exit Criteria.

Phases 12 (Application Qualification Ladder) and 13 (Compatibility
Challenge Suite) have real, substantive partial progress - RootsMagic work
has already produced generalized root-cause fixes, not application-specific
hacks, which is close to Phase 13's own bar - but are not credited as done
under this first pass of the policy; a future version bump can credit them
once reassessed with the same care.

The `tequila-loader32`/`tequila-abi32`/`tequila-pe` 32-bit-loader track
(aimed eventually at Phase 18's real Inno Setup installer) is prerequisite
work toward phases later than where the minor version currently sits; its
own incremental progress is patch-version work until it lets the 64-bit
`tequila-runtime` track (or its own track) actually cross a later phase's
own Exit Criteria.
