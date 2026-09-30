# Tequila Architectural Model

See `TEQUILA_DEVELOPMENT_PLAN_v0.1.md` for the full development plan; this
file tracks the standing architecture description as it evolves.

## Execution Path

```text
Windows EXE / application DLL
             |
             v
       PE32+ Loader
             |
             v
       Windows ABI Surface
             |
             v
    Behavior Normalization
             |
             v
    Tequila Semantic Runtime
             |
             v
        Host Interface
          /       \
         /         \
      Linux      DivergentOS
```

Application and vendor DLLs are executable foreign PE modules and are
loaded and executed similarly to EXEs.

Windows system DLL names and exports are primarily foreign ABI/interface
identifiers. Internally Tequila normalizes those calls into semantic
behaviors rather than reproducing Windows' DLL architecture merely
because Windows exposes the behavior through DLLs.

Example:

```text
KERNEL32.dll!CreateFileW
             |
             v
       Win32 ABI Adapter
             |
             v
          FILE.OPEN
             |
             v
     Tequila File Behavior
             |
             v
       Linux Host Backend
```

## Host Abstraction

The behavioral core must not directly depend upon Linux syscalls. Host
capabilities (memory, threads, time, filesystem, networking, display,
input, graphics, devices) are defined as actual requirements emerge, not
designed exhaustively in advance.

Displays follow the same rule, with one addition: Tequila renders every
pixel itself (`tequila-gdi`), so a display host only shows finished
frames. `tequila-host`'s `DisplayHost` trait has one backend per kind of
display. `tequila-display-headless` is permanent and is what tests and
comparisons use, and a Linux display backend sits alongside it. Windows'
USER semantics (`tequila-window`) never depend on a host window system.

```text
Tequila Runtime
      |
      v
Tequila Host API
     / \
    /   \
 Linux  DivergentOS
```

## Where things stand

Real Windows programs run on the Linux desktop: a MinGW-built drawing
program (`lab/corpus/tqdraw`) and two programs nobody wrote for Tequila,
Wine's Minesweeper and clock (see `lab/corpus/README.md`). What carries them:

- `tequila-window`: the USER model (windows, classes, queues, messages,
  focus, menus) with no host in it; `tequila-gdi`: every pixel drawn by
  Tequila itself (BGRA bitmaps, raster operations, DIB decoding);
  `tequila-display-headless` (permanent, deterministic) and
  `tequila-display-linux` (winit and softbuffer, scaled for the desktop).
- `tequila-runtime` behaviors: kernel32, user32 (dialogs, controls, menus,
  message boxes, scroll bars), gdi32 (memory DCs, `BitBlt`), advapi32's
  registry, and a native C runtime (`ucrtbase`/`msvcrt`); a TEB and PEB per
  thread, reached through `gs`.

Known gaps, so the next session does not rediscover them: there is one
typeface (stretched to the size a font asks for); SEH works for C
(`__try`/`__except`, `RaiseException`, hardware faults) and `setjmp`/`longjmp`,
stack overflow and calls through null pointers, and C++ exceptions (TQ74). PEB `ProcessParameters` exposes the image path
and command line (TQ77), with CLI image paths mapped to guest drives
(TQ78); `Ldr` and its three module lists name the executable and every
application DLL, but not until after a dynamically-loaded batch's own
`DllMain` calls have all returned (TQ80). Floating point is
missing from `printf`; delay-load imports are bound when the image loads; a
`LoadLibrary` of an application DLL nothing imports (TQ68) attaches it with
no TLS, even if it has a TLS directory. `docs/BEHAVIOR_LEDGER.md` says,
behavior by behavior, what is documented, inferred or open.

### C++ exceptions: working through the MinGW runtime (TQ74)

Scoping this surfaced a chain of real, previously-unexercised gaps, all
found and closed by running a normally linked (not freestanding) MinGW
`g++` throw/catch test program under Tequila and following each failure in
turn: critical sections (TQ69), the `_onexit`/`_cexit`/`signal` CRT hooks
(TQ70), imported *data* symbols — the first import Tequila ever bound to a
plain address rather than a generated stub (TQ71), the classic pre-UCRT
`__iob_func` (TQ72), and more stream functions plus the CRT's own internal
locks and `_errno` (TQ73). Confirmed along the way: MinGW's C++ exceptions
on this target use GCC's own Itanium-derived ABI riding on the same SEH
unwind-info mechanism C already uses (`__gxx_personality_seh0`, `__cxa_throw`,
`_Unwind_Resume` are statically linked into the image, not Windows imports),
and TQ61's SEH dispatch (`behaviors/seh.rs`) is written generically enough
to call whatever personality routine a frame's `UNWIND_INFO` names, with no
assumption that it is `__C_specific_handler` specifically.

Resolved in TQ74. The reproduction did not fail where the note above
first said: dispatch reached the cleanup landing pad, and the process then
died on a missing `puts`. With that added, the destructor ran in an endless
loop, because `RtlUnwindEx` resumed the target frame from the walked context
and discarded what the frame's personality routine had written into the
dispatcher's `ContextRecord`. GCC leaves the landing pad's selector in `RDX`
there, so `_Unwind_Resume` was handed garbage and found the same pad again.
Windows continues from the handler-modified context, and so does Tequila now
(`tests/pe/cxx_throw.cpp`, built by `tools/build-pe-fixtures.sh`).

## Repository Layout

```text
tequila/
├── crates/
│   ├── tequila-pe
│   ├── tequila-abi
│   ├── tequila-loader
│   ├── tequila-runtime
│   ├── tequila-objects
│   ├── tequila-memory
│   ├── tequila-fs
│   ├── tequila-registry
│   ├── tequila-window
│   ├── tequila-gdi
│   ├── tequila-display-headless
│   ├── tequila-display-linux
│   ├── tequila-host
│   ├── tequila-host-linux
│   ├── tequila-observe
│   └── tequila-cli
│
├── lab/
│   ├── probes/
│   ├── oracle/
│   ├── research/
│   └── corpus/
│
├── tests/
│   ├── pe/
│   ├── abi/
│   ├── behavior/
│   ├── differential/
│   └── applications/
│
├── docs/
│   ├── CONSTITUTION.md
│   ├── ARCHITECTURE.md
│   ├── BEHAVIOR_MODEL.md
│   ├── DCD.md
│   └── WINDOWS_CONTRACT_DATABASE.md (proposed, not started)
│
└── tools/
```

Do not create empty abstraction layers simply because they appear here.
Split components when their boundaries become real.
