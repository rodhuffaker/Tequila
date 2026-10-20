# Next step: understand the TFormBorder.Styling null-Self crash

Disassemble RootsMagic.exe (x64, PE32+) around RVA/file-offset `0x7F8CF4`
to find out what `TFormBorder.Styling`'s property setter reads at offset
`0x18` from a null/garbage `Self`, and why `Self` is null there. This is
the real, currently-live blocker for RootsMagic's missing text — not a
missing DirectWrite API (see `last_completed_step.md`: a temporary,
reverted probe reproduced this exact crash on current `master` the moment
`IDWriteFontCollection` was given a non-empty-and-findable font family,
contradicting commit `6e8da69`'s belief that the `AddMapping`
infinite-loop fix alone had already resolved it).

Do not re-enable the font collection (`font_collection_vtable[3] =
get_one` in `crates/tequila-runtime/src/behaviors/graphics.rs`) or make
`FindFamilyName` report "found" without also having a plan for this crash
— that combination is confirmed to crash RootsMagic itself, visibly (a
native `EAccessViolation` dialog, captured via `--dump-frame`), not just
fail to render text.

Reproduce the crash (diagnostic only — revert before committing anything
else):

```
cargo build -p tequila-cli
```

In `crates/tequila-runtime/src/behaviors/graphics.rs`, temporarily:
1. Add `font_collection_vtable[3] = get_one;` after the existing `[0..2]`
   assignments (restores a 1-family collection).
2. In `find_family_name`'s closure, change the `exists_ptr` write from
   `0u32` (FALSE) to `1u32` (TRUE).

Then:

```
rm -rf /tmp/tequila-rootsmagic/frames_crash
target/debug/tequila run --timeout-ms 20000 --display headless \
  --dump-frame /tmp/tequila-rootsmagic/frames_crash \
  /tmp/tequila-rootsmagic/app/RootsMagic.exe
pnmtopng /tmp/tequila-rootsmagic/frames_crash/surface_1.ppm > /tmp/tequila-rootsmagic/frames_crash/surface_1.png
```

The captured frame is the native `EAccessViolation` dialog itself (a small
420x120 surface, not the 624x441 welcome screen), confirming the crash.
**Revert both changes** (`git checkout -- crates/tequila-runtime/src/behaviors/graphics.rs`)
before doing anything else — this combination must not land without a fix
for the crash it causes.

What's worth trying once the crash is understood (do not attempt blindly —
each of these re-opens the same crash risk until the root cause is fixed):

- Implement `IDWriteFontFace::TryGetFontTable` (resource slot 12) to
  return real sfnt table bytes from `host_font()` (`ttf_parser::Face`
  already loads a real on-host TTF; check whether it exposes raw table
  data, or read the table directly from the font file bytes using the
  table directory). Confirmed-live evidence (this step): Skia requests the
  `'gasp'` table by its real OpenType tag through this exact method — this
  is probably how Skia means to get real glyph data, not through
  glyph-run/draw-text calls as previously assumed.
- Implement the plain getters now confirmed called once a family resolves:
  `IDWriteFont::GetWeight`/`GetStretch`/`GetStyle` (resource slots 4/5/6),
  `GetSimulations` (slot 10), and whatever resource slot 9 and 22 and the
  two new `write_factory` slots 23/25 turn out to be (not yet identified;
  dump their args again once the crash is fixed and compare against the
  `IDWriteFont`/`IDWriteFontFace`/`IDWriteFactory` vtable layout in the
  DirectWrite SDK headers).
- `IDWriteFont::CreateFontFace` (resource slot 13) still needs a real
  implementation (hand back `resource` itself, reused as the face, the
  same pattern every other object-returning slot in this file already
  uses) — this was added during the reverted probe and should be kept once
  the crash is sorted out, since nothing downstream can get an
  `IDWriteFontFace` without it.

No qualification has been done yet for opening an actual `.rmtree`
database, entering data, or any Delphi FireMonkey grid/report interaction
— text on this one startup screen is still the narrow target before moving
on to those.

Pre-existing and out of scope for this campaign, surfaced while running
`cargo test --workspace --no-fail-fast`: `tequila-window`'s
`invalidating_a_parent_reaches_its_children_unless_it_clips_them` fails on
`master` with no RootsMagic-related changes (verified via `git stash`). Not
previously documented in the baseline; flagged but not investigated.

Linux has an embedded GTK3 picker with all filters visible in one dialog,
case-insensitive `*`/`?` matching, active filter index return, and native save
overwrite confirmation. The Zenity fallback maps `*.*` to `*`, expands ASCII
case variants, broadens non-ASCII letters to `*`, and broadens long patterns.
The picker opened from native WordPad in Xephyr and showed its filter
selector; end-to-end filter switching and overwrite confirmation still need
qualification. Exact Windows wildcard and non-ASCII case parity are also
unverified. Windows-oracle RichEdit evidence is outstanding. Keep unsupported
RTF destinations/controls and
non-CP1252 code pages explicit; font-specific encodings and extended format
properties should follow exercised application needs. Default formatting now
has separate state, but SCF_WORD remains outside the model. RichEdit
EM_SETSEL/EM_GETSEL and EM_EXSETSEL/EM_EXGETSEL now convert between UTF-16
offsets and the scalar-based edit model; offsets inside a surrogate pair
clamp to its preceding boundary.

The common-dialog adapter now fills `lpstrFileTitle` with the selected leaf
name for A/W calls when the optional caller buffer is large enough. A too-small
title buffer is left untouched to avoid writing past guest memory; Windows
parity for that edge case is not yet qualified.

Common-dialog A strings now decode and encode Windows-1252, including the
0x80–0x9F punctuation range, for initial paths, titles, filters, selected
paths, and custom-filter writeback. Other active ANSI code pages remain
unsupported, and this mapping has not been checked against a Windows oracle.
