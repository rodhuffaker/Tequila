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
│   └── DCD.md
│
└── tools/
```

Do not create empty abstraction layers simply because they appear here.
Split components when their boundaries become real.
