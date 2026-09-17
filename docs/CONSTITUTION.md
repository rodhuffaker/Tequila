# Tequila Project Constitution

These rules are architectural invariants. See `TEQUILA_DEVELOPMENT_PLAN_v0.1.md`
for full context; this file exists so the invariants can be linked to and
checked against independently of the rest of the plan.

> **Tequila executes Windows code. It implements Windows behavior.**

> **Do not recreate Windows. Materialize Windows behavior on demand.**

> **Existing compatibility projects are research material, not Tequila's
> architecture. Extract behavioral knowledge; do not inherit
> architectural baggage.**

> **An application-specific workaround is evidence of an undiscovered
> behavioral requirement, not a satisfactory final implementation.**

> **If Tequila cannot explain what it did, its instrumentation is
> incomplete.**

> **Observable behavior on real Windows is the ultimate compatibility
> reference.**

> **Windows paths are a namespace, not a filesystem layout.**

> **The Windows registry is an interface, not necessarily Tequila's
> storage architecture.**

> **Applications are installed as applications, not miniature fake
> Windows installations.**

> **Compatibility differences are behavioral metadata, not separate
> environments.**

> **Known behavior executes deterministically. AI is a development and
> discovery mechanism, not part of the normal execution path.**

## Initial Scope

- Host: Linux x86-64
- Guest ABI: Windows x86-64
- Executable format: PE32+
- Primary implementation language: Rust
- 32-bit Windows applications: out of scope initially
- WOW64: out of scope
- Win16/DOS/NE: out of scope
- Windows 9x compatibility: not a goal
- Windows kernel drivers: out of scope initially
- Linux is the first host, not part of Tequila's identity
- DivergentOS is a future host backend

There are no Wine-style prefixes, fake Windows installations, mandatory
DLL overrides, renderer profiles, or user-selectable Windows versions in
the fundamental architecture.
