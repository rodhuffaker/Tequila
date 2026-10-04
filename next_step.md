# Next step: qualify WordPad interactive open, edit, and save

This is a recommended continuation inferred from the outstanding work in [the application probe notes](tests/applications/README.md), rather than an already recorded TQ93 commitment.

The last completed milestone is TQ92: startup and command-line RTF loading. The next useful milestone is a reproducible WordPad session that opens a file, changes its text, saves it to disk, and reloads the saved content.

## Start here

1. Reproduce the documented startup and mapped-drive RTF load probes using a standalone copy of Wine 9.0's AMD64 `wordpad.exe`. Follow the executable source and isolation instructions in [tests/applications/README.md](tests/applications/README.md). Capture bounded traces with `--trace --timeout-ms`; code `124` denotes the diagnostic deadline.
2. Exercise visible input and editing on the loaded document. Record the first failing command, unresolved import, guest exception, or incorrect observable behavior before choosing the implementation change.
3. Add a shared host-backed open/save picker path. The concrete current boundary is [common_dialog.rs](crates/tequila-runtime/src/behaviors/common_dialog.rs): `GetOpenFileNameA/W` and `GetSaveFileNameA/W` always cancel valid requests. Preserve cancellation/error reporting while supporting selected paths, guest buffer bounds, ANSI/UTF-16 output, and drive mapping.
4. Trace WordPad's actual save path and implement any missing shared behaviors it exposes. Verify durable output through the filesystem; the existing in-memory IStorage implementation alone does not establish persistence.
5. Add focused guest regression coverage for successful file selection and the newly implemented behavior. Keep the existing cancellation, RichEdit stream, storage, and toolbar regressions passing, then run `cargo test --workspace`.
6. Update the application probe notes and behavior ledger with the observed results and remaining limitations.

## Completion criteria

- WordPad opens a selected file, accepts a text edit, and saves to a mapped host path.
- A fresh process reloads the saved file and shows the edited text.
- Cancellation leaves the application usable, and supported operations produce no unresolved imports, failed window creations, or guest exceptions.
- The qualification record states the supported text/basic RTF scope and any formatting loss. Full RichEdit formatting remains a separate milestone.

Continue with WordPad as the current application target. The existing notes reject Rufus 4.15 as the next target because of UPX/delay-import validation and substantial device-support requirements.
