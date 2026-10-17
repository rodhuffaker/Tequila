# Next step: RichEdit paragraph formatting

Character runs (bold/italic/underline/strikeout, size, color, font face) now
round-trip through `EM_SET/GETCHARFORMAT` and RTF. Common-file dialogs now
carry named filters and selected indices through the host picker.

Add a paragraph model (alignment, indents, tab stops) and
`PARAFORMAT`/`PARAFORMAT2` via `EM_SETPARAFORMAT`/`EM_GETPARAFORMAT`, carried
per paragraph and emitted as `\ql`/`\qc`/`\qr`/`\li`/`\fi` etc. Also consider
`CHARFORMAT2` fields once a guest exercises them.

Remaining file-dialog work: replace the two-stage Zenity type/picker UI with
a backend that reports filter changes in the picker, support custom filters,
and qualify wildcard/case behavior against Windows. Keep `lpstrDefExt` as the
suffix source until a Windows oracle settles selected-filter interaction.

Still unproven without a Windows oracle: every RichEdit RTF detail here is our
own serialization. Live WordPad/Zenity overwrite and filter selection should
be qualified on isolated Xvfb if available.
