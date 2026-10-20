# Next step: find why RootsMagic's welcome screen never selects a font

Continue the RootsMagic campaign by finding what, in the guest code between
GDI+/DirectWrite setup and the point where text should be drawn, causes
RootsMagic 12's welcome screen to skip text rendering entirely. The startup
latency question this replaces is resolved (see `last_completed_step.md`):
the real freeze is ~7.6 real seconds, not 30-45, and is ordinary one-time
guest work, not a Tequila inefficiency worth chasing further right now.

Reproduce, now with a visual check (no `--trace` needed to see the result,
though it helps to cross-reference):

```
cargo build -p tequila-cli
mkdir -p /tmp/tequila-rootsmagic && cp -r "/home/rodney/.wine/drive_c/Program Files (x86)/RootsMagic 12" /tmp/tequila-rootsmagic/app
target/debug/tequila run --timeout-ms 20000 --display headless \
  --dump-frame /tmp/tequila-rootsmagic/frames \
  /tmp/tequila-rootsmagic/app/RootsMagic.exe
pnmtopng /tmp/tequila-rootsmagic/frames/surface_1.ppm > /tmp/tequila-rootsmagic/frames/surface_1.png
```

(`--dump-frame` is new this session — see `last_completed_step.md`. Use
the x64 `Program Files (x86)/RootsMagic 12` copy, not `RootsMagic 11`,
which is 32-bit PE32 and out of scope per the Constitution.)

The captured frame shows a green title banner and two circular
forward-arrow icons rendering correctly on a white background — the window
is genuinely live and drawing, not blank — but carries no text at all,
where real RootsMagic shows labelled choices next to those icons (e.g.
"Open a sample file", "Create a new tree"). The frame is stable (identical
at 20s and 35s), so this is the settled state, not an in-progress render.

What's already known, to avoid re-deriving it:

- `DWriteCreateFactory` is called once; nothing downstream of it
  (`CreateTextFormat`, text layout, glyph-run drawing) is ever called.
- GDI+ sets up a `Graphics` context and a string format (trimming,
  alignment, measurable character ranges, typographic rendering hint), but
  `GdipDrawString`/`GdipMeasureString` is never called.
- No font-selection API of any kind (`CreateFontIndirectW`,
  `EnumFontFamiliesExW`, etc.) is called anywhere in the whole trace.
- A Direct3D9 device is created (`Direct3DCreate9` succeeds) but is not
  used to draw anything for this screen — the one-time paint goes through
  GDI/GDI+ (`GDI.BLIT` x2), not D3D9 draw-primitive calls.

So whichever FireMonkey subsystem is responsible for this screen's text
decides, before reaching any font or text-measurement call, not to draw
text at all — this looks like a silent branch on some earlier
capability/resource check returning an unexpected value under Tequila,
not a missing or broken text-drawing API (since no text-drawing API is
ever attempted). Candidates worth tracing: whatever immediately follows
the GDI+ `StringFormat` setup calls in the guest's own code (use `--trace`
and walk forward from the last `GDI.PLUS.STRING_FORMAT.*` event by
`caller_rva` to see what the exe does with the configured format object);
a DPI or device-capability query that might be returning something the
app's text path treats as "don't draw text here"; or a font/resource file
the app expects to find (an embedded font resource, a `.ttf` under its own
directory, or a system font enumeration the app expects to be non-empty)
that Tequila reports as absent or empty.

No qualification has been done yet for opening an actual `.rmtree`
database, entering data, or any Delphi FireMonkey grid/report interaction
— establishing readable text on this one startup screen is the next
concrete, narrow target before moving on to those.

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
