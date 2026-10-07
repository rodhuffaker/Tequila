# Last completed step: Linux file-selection backend

Continuation performed on 2026-10-06 from commit `c5ec47e` (host-mediated
file selection). The Linux backend now invokes Zenity in interactive CLI
sessions, with initial host-directory and title hints and overwrite
confirmation for save requests. Headless sessions retain cancellation.

The host API now accepts/returns host paths. Windows-path translation stays
in the runtime and filesystem namespace. Selected paths outside mapped
roots and names that cannot round-trip through Windows parsing are rejected.
The selected-file guest fixture covers ANSI/Unicode open and save results,
path offsets and required-size reporting for short buffers.

Validation: all workspace tests passed outside the sandbox; inside it,
required guest-memory syscalls failed with EPERM. PE fixtures were rebuilt.
A bounded headless WordPad startup probe returned 124 in its message loop,
without unresolved imports, failed window creations or guest exceptions in
the trace. Logs are in `/tmp/tequila-continue-final.log` and
`/tmp/tequila-continue-wordpad.log` (temporary, not repository artifacts).

The native picker UI and WordPad's interactive open/edit/save/reload workflow
remain unqualified. See [application notes](tests/applications/README.md)
and [behavior ledger](docs/BEHAVIOR_LEDGER.md) for the scope and limitations.
