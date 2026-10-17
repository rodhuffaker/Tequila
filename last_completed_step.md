# Last completed step: common-file dialog filter selection

File dialogs now carry ANSI/UTF-16 `lpstrFilter` names and semicolon-separated
patterns to the host and write back its selected one-based `nFilterIndex`.
Zero/out-of-range input defaults to the first available type; no filters use
zero. Reads are bounded and malformed input fails diagnostically.
`lpstrDefExt` remains the suffix source.

The Linux Zenity backend presents a type radiolist before the file picker
when multiple types exist, then applies the chosen filter. This extra dialog
is necessary because Zenity does not report its active picker filter.

`entry_file_dialog_filters` verifies request decoding, input index handling,
changed selection writeback, A/W paths and suffix independence. A boundary
unit test rejects incomplete/unreadable lists. See docs/BEHAVIOR_LEDGER.md for
source provenance and remaining limitations. Live Zenity and Windows oracle
qualification remain unproven.

`cargo fmt --all --check`, `git diff --check` and `cargo test --workspace`
passed (476 tests passed, 1 ignored). Tests required execution outside
the sandbox because guest-memory access was denied inside it.
