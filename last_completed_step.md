# Last completed step: RichEdit formatting import

RTF stream-in now populates the existing character, font and paragraph models.
The scoped parser restores group state, reads font/color tables, models common
character effects, sizes, faces, colors, alignment, indents and plain tabs,
and handles Unicode fallback counts and UTF-16 surrogate pairs. Ignorable and
known non-body destinations are skipped, including nested groups; binary data
is consumed by its declared length.

Unedited streams retain their exact source bytes. Editing now serializes the
supported imported formatting. Fixed a serializer leading-space defect after
tables and supplementary-Unicode output. The independent round-trip guest
checks imported CHARFORMAT properties and preservation after a real text edit.
Unit regressions cover nested groups, tables, paragraph state, Unicode and
parse/serialize stability after appending text.

This is a scoped importer: ANSI code pages beyond the existing Latin-1 subset,
styles, lists, tables, objects and extended format properties remain outside
the model. Unknown properties are ignored; arbitrary edited RTF fidelity is
not claimed. Windows-oracle and isolated live WordPad qualification remain
outstanding.

Validation: workspace tests passed (479 passed, 1 ignored); focused parser
regressions and all five RichEdit guest tests passed after the final changes.
`cargo fmt --all --check` and `git diff --check` passed. Guest tests require
execution outside the sandbox because it denies guest-memory access.
