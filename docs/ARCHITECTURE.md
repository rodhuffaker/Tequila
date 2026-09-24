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
