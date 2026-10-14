# Last completed step: RichEdit per-character formatting

The RichEdit control now carries a per-character formatting run vector
(`ControlState::char_fmt`) kept aligned with the text by `edit_replace`;
inserted characters take an empty-selection `EM_SETCHARFORMAT` format
(`pending_fmt`) or inherit the character to their left. `EM_SETCHARFORMAT`
applies bold/italic/underline/strikeout, size (twips/10 → half-points) and color
to the selection (or the whole control without `SCF_SELECTION`); an empty
selection sets only the insertion format. `EM_GETCHARFORMAT` reports the
attributes uniform across the selection (a `CFM_*` bit only where every
character agrees) with effects/yHeight/color written back within the structure's
cbSize, returning the mask. `EM_STREAMOUT`/`SF_RTF` serializes non-default runs
with a `\colortbl` and `\b`/`\i`/`\ul`/`\strike`/`\fsN`/`\cfN` toggles; all-
default text still yields minimal RTF and a loaded-but-unedited document still
streams back verbatim.

A new freestanding guest `entry_richedit_format` makes `Hello` bold+red and
`world` italic, checks `EM_GETCHARFORMAT` reports italic-not-bold on the italic
run and no uniform bold/italic across the whole span, and that the RTF carries
`\b\cf1`, `\i`, a `\colortbl` and `\red255\green0\blue0`. It ran red before
implementation and passes now.

`cargo fmt --all --check` and `cargo test --workspace` (473 passed, 1 ignored)
are green. This models character runs only — not paragraph formatting,
fonts/faces, tabs or `CHARFORMAT2` extensions — and was not compared against a
real Windows RichEdit's own RTF. See docs/BEHAVIOR_LEDGER.md.
