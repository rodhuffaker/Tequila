# Last completed step: RichEdit paragraph formatting

Added paragraph alignment, first-line/right indents, subsequent-line offsets,
relative indent changes and up to 32 plain left tab stops. EM_SETPARAFORMAT
and EM_GETPARAFORMAT accept PARAFORMAT/PARAFORMAT2's common prefix. Get masks
mixed attributes; Set updates touched paragraphs with partial masks.

Paragraph properties survive insertion, splitting and joining, including the
final empty paragraph. RTF output combines paragraph controls with character
runs. Text replacement and stream-in reset paragraph state. Extended fields,
numbering, paragraph rendering and imported RTF format modeling remain out of
scope. Invalid or unsupported setters return zero without mutation.

The independent entry_richedit_paragraph guest checks both layouts, selection
boundaries, mixed masks, edit inheritance, relative indents, RTF and rejection
of short structures/excessive tab counts. Behavior is documentation-derived;
Windows oracle and live WordPad qualification are still outstanding.

Validation: `cargo fmt --all --check`, `git diff --check` and
`cargo test --workspace` passed (477 passed, 1 ignored). All five RichEdit
guest tests passed again after the final edit-mapping improvement. Guest
tests ran outside the sandbox because guest-memory access is denied inside it.
