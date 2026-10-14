# Last completed step: Save As overwrite safety and OFN_EXTENSIONDIFFERENT

A Save dialog carrying `OFN_OVERWRITEPROMPT` now re-checks the final mapped
guest destination after `lpstrDefExt` is appended. If that destination maps to
an existing host file the picker itself never checked (its own returned path
differs), the adapter asks the host to confirm replacement via the new
`HostFiles::confirm_overwrite` (a `--question` Zenity prompt on interactive
Linux; non-interactive backends refuse). Declining fails the call with no
common-dialog error and leaves the original bytes untouched.

Separately, an explicitly typed extension that differs from `lpstrDefExt`
(case-insensitive) now sets `OFN_EXTENSIONDIFFERENT` (`0x400`) in `Flags`; a
matching extension clears it. The explicitly chosen suffix is preserved and no
host overwrite prompt is raised for it.

Three freestanding guest fixtures (`entry_file_dialog_overwrite`,
`entry_file_dialog_explicit`, plus the existing extension-append) ran red on the
missing behavior and pass now. `cargo fmt --all --check` and
`cargo test --workspace` (471 passed, 1 ignored) are green. Qualified by
portable runtime tests only; interactive overwrite against real WordPad on a
live Zenity picker remains unproven. See docs/BEHAVIOR_LEDGER.md.
