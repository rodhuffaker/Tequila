# Last completed step: WordPad new-file basic-RTF Save As

A focused freestanding guest now checks `GetSaveFileNameW` and
`GetSaveFileNameA` when the selected mapped name has no suffix. Tequila
appends the requested `lpstrDefExt` (`rtf` in Wine WordPad's actual Save As
request) before writing the guest path and computing its filename/extension
offsets. The test ran red before implementation and passes now.

Using real Zenity on isolated Xvfb, a new WordPad document saved as the
extensionless `tequila-saveas-quick` produced basic RTF at
`tequila-saveas-quick.rtf`, containing `Second saveas`; WordPad's title changed
to the new filename and the process exited 0 on close. A fresh process opened
that file, visibly displayed `Second saveas`, and exited 0 on close. A separate
native Save As cancellation did not create a file and exited normally. The
probe RTF files were removed from the repository after verification.

`cargo fmt --all --check`, the targeted dialog fixtures, `cargo test --workspace`,
and `cargo build -p tequila-cli` passed. This qualifies basic-RTF new-file
Save As and extension insertion, not overwrite safety, picker filter behavior,
formatting preservation, or arbitrary desktop configurations. GTK's filename
completion blocked the exploratory overwrite probe until its deadline; the
existing file was unchanged. See tests/applications/README.md and
next_step.md for the remaining boundary.
