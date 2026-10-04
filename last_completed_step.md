# Last completed step: TQ92 — WordPad command-line RTF load

Repository inspected on 2026-10-03. Latest commit: `a38baf584cc438e751028ee81d24bd6b05c22fd8` — “Support WordPad startup and basic document loading,” committed 2026-10-01. The working tree was clean before these handoff notes were added.

The project has reached the real GUI application work in Campaign 2. The latest documented completed milestone is **TQ92**, following TQ90 toolbar support and TQ91 WordPad startup compatibility.

## What was completed

- WordPad creates its main window, bitmap-backed toolbars, ComboBoxEx controls, and RichEdit editor, enumerates fonts, and enters its message loop.
- With a mapped `C:` drive and an RTF filename argument, WordPad opens and reads the file, streams 33 characters into RichEdit, updates its recent-file menu, and reaches the message loop.
- Supporting behavior includes basic RichEdit text/RTF streaming, in-memory IStorage/IStream interfaces, toolbar state and commands, font enumeration, and additional CRT, shell, and menu APIs.
- Open/save dialog imports resolve, but valid requests return cancellation without showing a picker.

## Evidence and limits

The recorded bounded WordPad runs return diagnostic timeout code `124`, with no unresolved imports, window-creation failures, or guest exceptions before timeout. This demonstrates startup and command-line loading, not normal completion or full interactive usability.

The repository contains guest regression fixtures for toolbar behavior, storage streams, RichEdit streaming, and file-dialog cancellation. This inspection did not rerun the tests or application probes.

RichEdit discards imported RTF formatting. Storage streams are held in process memory and do not serialize compound files. Interactive editing, file selection, durable saving, printing, drag/drop, and broader menu behavior remain unqualified.

## Source of truth

- [Application probe history and reproduction instructions](tests/applications/README.md)
- [Behavior ledger, especially TQ90–TQ92](docs/BEHAVIOR_LEDGER.md)
- [Guest regression tests](crates/tequila-cli/tests/run.rs)
- [Overall development plan](TEQUILA_DEVELOPMENT_PLAN_v0.1.md)
