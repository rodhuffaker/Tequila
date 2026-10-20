# Next step: find why RootsMagic's welcome screen never draws text

Continue tracing why RootsMagic 12's welcome screen renders its icons and
banner but no text at all (see `last_completed_step.md` for how this was
narrowed down). Filling in `SPI_GETNONCLIENTMETRICS` properly was necessary
but not sufficient — the captured frame is unchanged, and still zero
font-selection calls (`CreateFontIndirectW`, `EnumFontFamiliesExW`, etc.)
happen anywhere in the whole run.

Reproduce:

```
cargo build -p tequila-cli
mkdir -p /tmp/tequila-rootsmagic && cp -r "/home/rodney/.wine/drive_c/Program Files (x86)/RootsMagic 12" /tmp/tequila-rootsmagic/app
target/debug/tequila run --trace --trace-file /tmp/tequila-rootsmagic/trace.jsonl --timeout-ms 20000 --display headless \
  --dump-frame /tmp/tequila-rootsmagic/frames \
  /tmp/tequila-rootsmagic/app/RootsMagic.exe
pnmtopng /tmp/tequila-rootsmagic/frames/surface_1.ppm > /tmp/tequila-rootsmagic/frames/surface_1.png
```

(Use the x64 `Program Files (x86)/RootsMagic 12` copy, not `RootsMagic 11`,
which is 32-bit PE32 and out of scope per the Constitution.)

The strongest lead right now: immediately after the (now-fixed)
`SPI_GETNONCLIENTMETRICS` call, the guest does two `FindResourceW` probes
of type `0xa` (`RT_RCDATA`) that miss, then a third that hits and loads a
large (~2.2 MB) `RT_RCDATA` resource via
`LoadResource`/`LockResource`/`SizeofResource`. That size and resource
type strongly suggest a bundled FireMonkey style resource — the
vector-graphics/brush/text-style definitions FireMonkey's themed controls
read instead of calling classic GDI text APIs directly. If that resource
is being misread, only partially understood, or something it points to
(e.g. a brush or font reference inside it) resolves to nothing under
Tequila, FireMonkey's style system could legitimately decide there's no
text style to draw with — which would explain zero text-drawing calls
without any crash or visible failure. Worth doing next:

- Use `tequila inspect` (or extract the resource directly from the PE) on
  this specific `RT_RCDATA` resource to see what it actually contains —
  is it a recognizable FireMonkey style/stream format, and does it
  reference a font or color that Tequila would need to resolve?
- Trace forward from the successful `LoadResource`/`LockResource` call
  (event ~38439-38441 in a fresh trace) to see what the guest does with
  the resource bytes — does it get parsed by a recognizable "stream
  reader" pattern, and does that parse ever reach something font-related?
- Rule out (or confirm) whether this resource load is even on the critical
  path for the two FindResourceW misses that precede it — they might be
  probing for an optional higher-DPI or dark-mode variant that doesn't
  exist in this build, which would be unrelated to text.

No uxtheme.dll or dwmapi.dll theme-font calls exist anywhere in the trace,
which rules out the classic `GetThemeSysFont` path as what's being
skipped — this isn't a theming API gap, if anything is being skipped it's
upstream of any such call.

No qualification has been done yet for opening an actual `.rmtree`
database, entering data, or any Delphi FireMonkey grid/report interaction
— establishing readable text on this one startup screen is still the
narrow target before moving on to those.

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
