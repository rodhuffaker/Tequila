# Next step: Native RichEdit import and file-dialog qualification

CP1252 import and supported paragraph/character formatting pass independent
guest edit/save/reopen checks and a real Wine WordPad headless session. The
native WordPad/Zenity selected-open/edit/save/fresh-process-reopen workflow
also passed in a private Xephyr display. Common-file dialogs now model
`lpstrCustomFilter`, including index zero and pattern writeback for A/W calls.
Obtain Windows-oracle RichEdit evidence and continue file-dialog qualification.

Linux has an embedded GTK3 picker with all filters visible in one dialog,
case-insensitive `*`/`?` matching, active filter index return, and native save
overwrite confirmation. The Zenity fallback still maps `*.*` to `*`, expands
ASCII case variants, and broadens long patterns. The picker opened from native
WordPad in Xephyr and showed its filter selector; end-to-end filter switching
and overwrite confirmation still need qualification. Exact Windows wildcard
and non-ASCII case parity are also unverified. Windows-oracle RichEdit evidence
is outstanding. Keep unsupported RTF destinations/controls and
non-CP1252 code pages explicit; font-specific encodings and extended format
properties should follow exercised application needs. Default formatting now
has separate state, but SCF_WORD and UTF-16 selection-index parity remain
outside the model.
