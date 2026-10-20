# Next step: implement IDWriteFactory::CreateGlyphRunAnalysis for real

The missing mechanism from commit `6e8da69` ("the mechanism Skia4Delphi
uses to get glyph shapes for the canvas hasn't been identified yet") is
now identified: **`IDWriteFactory::CreateGlyphRunAnalysis`**
(`write_factory` vtable slot 23 in `crates/tequila-runtime/src/behaviors/
graphics.rs`), DirectWrite's real glyph-rasterization entry point. See
`last_completed_step.md` for the bisection that pinned this down and two
confirmed dead ends — read it before touching this again, especially the
one about `E_NOTIMPL` making things worse (a real host segfault, not a
guest exception).

It is currently `logged_no_op`: "succeeds" (`S_OK`) without writing its
output `IDWriteGlyphRunAnalysis**`, so the caller gets a garbage/
uninitialized pointer back as a "successful" result and calls a method
through it next — the proximate cause of both crashes found this session
(the Tequila-side `0x1808fdea9` write-to-0x0, and the worse segfault from
naively failing it instead).

**The real fix is a real implementation, not another bare return code.**
`CreateGlyphRunAnalysis(glyphRun*, pixelsPerDip, transform*, renderingMode,
measuringMode, baselineOriginX, baselineOriginY, IDWriteGlyphRunAnalysis**)`
needs to:

1. Return a real stand-in object (reuse `resource`, the same pattern every
   other object-returning slot in this file already uses) through the
   output pointer — **check it's non-null first**, the same lesson already
   learned for `CreateFontFace` and `FindFamilyName` elsewhere in this
   file.
2. Give that stand-in's vtable real implementations for whatever
   `IDWriteGlyphRunAnalysis` methods Skia actually calls next —
   `GetAlphaTextureBounds` and `CreateAlphaTexture` are the two that matter
   (DirectWrite SDK: `IDWriteGlyphRunAnalysis` has `GetAlphaTextureBounds`
   at slot 3 and `CreateAlphaTexture` at slot 4, after the usual
   QueryInterface/AddRef/Release at 0-2). These need to produce **real
   rasterized glyph coverage data**, not just avoid crashing — Tequila
   already has everything needed to do this for real: `tequila_gdi::layout`
   plus `bitmap.text_in` (used by `render_text`/`draw_dwrite_text` lower in
   this same file) already rasterizes text from a real host font
   (`host_font()`, DejaVu/Liberation via `ttf_parser`) onto a bitmap. The
   job here is extracting a single glyph run's alpha-coverage bytes in the
   shape `CreateAlphaTexture`'s caller expects (a `DWRITE_TEXTURE_TYPE`
   bitmap, width × height bytes, one byte per pixel) rather than drawing
   straight onto a window surface.
3. Back `IDWriteFontFace::TryGetFontTable` (resource slot 12) with real
   sfnt table bytes too, now that it's confirmed Skia actually asks for
   them (the `'gasp'` table, by real OpenType tag, found two steps ago) —
   `ttf_parser::Face::table_data(tag)` should supply this directly from
   `host_font()`; `Tag::from_bytes` needs the Windows-packed tag
   byte-swapped first (`Tag::from_bytes(&windows_tag.to_le_bytes())`,
   confirmed by matching the observed `0x70736167` arg to `"gasp"`).

To get back to the reproduction state (diagnostic only — bisected and
written up in `last_completed_step.md`; revert before committing anything
that isn't a real, tested implementation):

1. `font_collection_vtable[3] = get_one;` (non-empty collection).
2. `find_family_name`'s `exists_ptr` write: `1u32` instead of `0u32`.
3. A working, null-pointer-safe `CreateFontFace` (resource slot 13) —
   hand back `resource`.
4. `TryGetFontTable` (resource slot 12) answered at all — even the
   confirmed-safe "honestly not found" response is enough to reach
   `CreateGlyphRunAnalysis`; it doesn't need real data just to reproduce.

Then run with `--trace --dump-frame <dir>` and check the dumped frame
visually (not just exit code — a timed-out-looking exit can still be a
live crash-dialog window; `pnmtopng` the `.ppm` and look).

To disassemble a *guest* crash and trace its call chain (useful for a
different kind of bug than this one, but kept here since it's been needed
twice this campaign — `objdump` handles this PE32+ binary natively, `file
format pei-x86-64`, no conversion needed; image base is `0x140000000`):

```
objdump -d --start-address=<addr-0x100> --stop-address=<addr+0x200> \
  /tmp/tequila-rootsmagic/app/RootsMagic.exe
objdump -d /tmp/tequila-rootsmagic/app/RootsMagic.exe > /tmp/tequila-rootsmagic/rm_full_disasm.txt
grep -n "call   0x<target_address>\b" /tmp/tequila-rootsmagic/rm_full_disasm.txt
```

Tequila's own `EXCEPTION.FAULT.DETAIL` trace event (with `--trace`) carries
full register state and a 16-qword stack dump at a guest crash — real
return addresses can be read off `stack[(locals_size)/8]` without a
debugger. This does **not** apply to a crash inside Tequila's own injected
code (like this step's two crashes) — there, the useful signal was the
DWRITE-DEBUG trace tail (what was about to be called) plus knowing the real
DirectWrite vtable layout, not disassembling RootsMagic.exe.

No qualification has been done yet for opening an actual `.rmtree`
database, entering data, or any Delphi FireMonkey grid/report interaction
— text on this one startup screen is still the narrow target before moving
on to those.

Background reading before touching this subsystem further: `/home/rodney/
rootsmagic-wine-test/` (not part of this repo) is an independent, extensive
prior investigation into RootsMagic 11 under Wine with real `dwrite`/`d2d1`
(summarized in `last_completed_step.md`). It confirms Direct2D is
RootsMagic's real canvas/text backend, and that even Wine's much more
complete Direct2D needed substantial additional layer/geometry work to get
usably far — treat this as a multi-step subsystem, not a single missing
method, and budget accordingly.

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
