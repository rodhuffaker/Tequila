# RootsMagic 12 Edit Person rendering investigation

Status: **unresolved**. Tequila still renders the lower Facts table's Details
text as tiny horizontal fragments. The app's right-side fact detail pane shows
the selected fact, so this is a rendering-path failure in the table, not
evidence that the selected person has no facts. The text is already malformed
in the bitmap captured before the final GDI `BitBlt`. No change so far is a
verified fix. The latest visible capture (`/tmp/rm12-current-audit.png`) still
shows the failure with the D3D11 renderer enabled. Confirmed unchanged after
updating the real install to **RootsMagic 12.1.2** (see "RootsMagic 12.1.2
update" below) -- this is a Tequila rendering-path bug, not something a
RootsMagic update fixes or a database/version artifact.

A 2026-10-26 session did the most exhaustive live elimination pass so far
(see "Exhaustive rendering-path elimination" below): essentially every
drawing API Tequila implements was traced across multiple live Edit Person
captures and shown to be **not** the mechanism, including several that
previous sessions never actually got a working trace for (several diagnostic
switches turned out to have sample caps that startup activity exhausted
before Edit Person ever opened -- now fixed). The exact mechanism remains
unidentified, but the search space is now much smaller than before.

## Symptom and comparison

- In RootsMagic 12 under Tequila, the Edit Person dialog opens and shows the
  selected person's details, but the lower Facts table's Details strings are
  visibly reduced to short dotted/dashed horizontal fragments. The problem was
  reported for all people, so the person's genealogy data is not the useful
  variable in this repro.
- Selecting a fact shows its date and place in the right-side pane. The
  sentence text is visible there too, but one capture displays mojibake such
  as `JosÃ©`, which is a separate encoding symptom from the clipped table text.
- The upper relationship rows and other labels render readable text. Some
  icons (plus, trash, and overflow) initially had black backgrounds; after
  alpha handling changes, the user confirmed those icons looked correct. That
  visual improvement did not fix the lower fact rows.
- A comparison launch under Wine rendered the same dialog differently and
  established that this is Tequila-specific. No controlled pixel-by-pixel
  Wine/Tequila capture of the same draw call has been completed yet.
- Screenshot `/tmp/rm12-current-edit.png` records the latest visible failure.
  `/tmp/rm12-bitblt-source-edit.png` and
  `/tmp/rm12-bitblt-dest-edit.png` show that the fact text was already broken
  before and after the sampled `BitBlt` copy.

## Investigation and changes so far

### Graphics and DPI support

The preceding RootsMagic work added real desktop DPI reporting, Direct2D
render-target DPI tracking and DIP-to-pixel scaling, and broader D3D9 support.
The D3D9 work includes render-target/backbuffer tracking, surfaces and
readback, `Present`, resource formats and pitch, fixed-function triangle
drawing, blending, glyph alpha handling, `DrawPrimitive`, and
`DrawIndexedPrimitive`. RootsMagic also queries D3D10/DXGI interfaces, so
Tequila gained D3D10/IDXGI `QueryInterface` handling and the
`IDXGIDevice -> IDXGIAdapter -> IDXGIFactory` parent chain. These changes
allowed the dialog and its surrounding UI to draw; they did not make the fact
Details text readable.

A narrowly matched FireMonkey 2D projection experiment applied captured D3D9
vertex-shader constants to large render targets. It built and was tried in the
visible dialog; the fact rows remained broken. DPI handling and this projection
experiment are not confirmed causes of the remaining defect.

### DirectWrite glyph rasterization

Commit `3c3931a` changed DirectWrite glyph-run rendering to rasterize the
original glyph IDs from the host TrueType face instead of reverse-mapping each
glyph ID to a guessed Unicode character. This avoids a lossy conversion for
shaped runs, but a new Edit Person capture still showed the same broken fact
rows. The change is therefore **not a fix for the reported symptom**.

The glyph alpha captures from the first 32 DirectWrite requests show
recognizable glyph shapes from the large person-name banner. That only confirms
those captured masks are shaped reasonably; it does not validate the small
fact-table masks or their later upload, texture sampling, blending, or clipping.

### D3D11 device creation and rendering path

A full Wine trace and a fresh Tequila run establish that RootsMagic calls
`D3D11CreateDevice` from `d3d11.dll` twice, first requesting the hardware
driver and then WARP. Tequila had registered that entry point under
`d3d10.dll`; it is now registered under `d3d11.dll`. Tequila returns an
ID3D11Device and ID3D11DeviceContext with feature level 11_0, and supplies
guest objects for the textures, buffers, views, shaders, layouts, and states
used by this path. The context slot layout was corrected to account for
inherited ID3D11DeviceChild methods; in particular, Wine's `Map` call at
method slot 14 now reaches `Map` and returns mapped data and row/slice pitch.

The Wine trace uses context slots 7/10/16 for VS constants, PS samplers, and PS
constants, and slots 89/95 to query render targets and viewports. The vtable
indices were checked against `ID3D11DeviceContextVtbl` in the MinGW D3D11
header. Correct slots for the exercised operations are: `RSSetState` 43,
`RSSetViewports` 44, `CopySubresourceRegion` 46, `CopyResource` 47,
`UpdateSubresource` 48, `ClearRenderTargetView` 50, `OMGetRenderTargets` 89,
and `RSGetViewports` 95. The previous handlers were one or two slots early;
the live Tequila trace showed a rasterizer-state pointer misread as the viewport
count and denormal garbage viewport values. The rebuilt run now captures the
Wine-equivalent 12x54 viewport as `[0, 0, 12, 54, 0, 1]`.

The Wine trace also calls `ID3D11Device1::CreateBlendState1` and creates an
event query, then polls it with `GetData`. The device vtable now exposes
`ID3D11Device1`, creates `BlendState1` children using the 328-byte D3D11.1
descriptor (normalizing RT0's shifted blend fields for software blending), and
supports `ID3D11BlendState1` QI. It also handles `CheckFeatureSupport` for the
three feature records Wine requests, plus synchronous event-query `End` and
`GetData` behavior. This follows the captured calls; it does not emulate
unobserved query types.

Tequila stores the relevant bindings and implements resource creation,
mapping, render-target clearing, resource updates, and region-aware texture
copies. `DrawIndexed` recognizes the exact FireMonkey shader pair from the
Wine trace (1,028-byte VS and 956-byte PS): it applies the VS constant-buffer
transform, interpolates UVs, samples the texture alpha, modulates by the PS
constant color, and blends into the bound target. The implementation is
limited to that captured shader pair and triangle-list input layout. In the
rebuilt Tequila run `/tmp/rm12-tequila-d3d11-vtable-fix.log`, the initial
12x54 icon draw reached 386 shaded samples with viewport `[0, 0, 12, 54, 0,
1]`. The `OMGetRenderTargets`/`RSGetViewports` calls arrived at slots 89/95,
matching the header. This proves the corrected dispatch reaches the
rasterizer, but does not verify the Edit Person fact text; that dialog still
needs a draw capture with this build.

The Wine trace calls `OMSetBlendState` at slot 35 and
`OMSetDepthStencilState` at slot 36 (73 times each in the captured rendering
sequence). The previous Tequila handler mistakenly treated slot 34 as the
blend state, slot 35 as the depth state, and ignored slot 36. The handlers now
match the header: 35 stores the blend descriptor and blend factors, 36 stores
the depth-stencil state, and 43 stores the rasterizer state. In the fresh
`/tmp/rm12-blend-slot-fix.log` run, calls arrived at slots 35/36 and the first
12x54 pipeline reported blend factors `2/6` from the bound descriptor. The
dialog itself was closed during this capture, so this dispatch correction is
not yet visually verified against the broken fact rows.

### D3D9 draw and texture tracing

Environment-gated traces were added for D3D9 draws, textures, render targets,
texture unlocks, and DirectWrite alpha textures. In the captured run:

- An earlier Tequila capture of Edit Person used a FireMonkey D3D9 path. Draw traces include
  `DrawIndexedPrimitive` calls and a 410x484 render target, with textures such
  as 64x64, 48x48, and 12x54. The 12x54 texture was identified as the toolbar
  overflow-dot icon, not the fact text.
- The trace showed no corresponding unimplemented-call/runtime error for the
  observed D3D9 calls. This is limited to that captured run and does not prove
  every graphics API used by RootsMagic is implemented correctly.
- The bounded draw texture samples did not reveal the fact text atlas. The
  initial unlock captures were icons, not glyph atlases. The target-dump size
  filter also failed to capture the relevant text target in that run.
- `DrawPrimitiveUP` and `DrawIndexedPrimitiveUP` handlers were added in the
  working tree as a possible missing path. The trace emitted no
  `D3D9-UP-DRAW` lines, so these handlers were not exercised in the captured
  dialog and cannot explain or fix the observed failure yet.
- D3D9 texture alpha preservation improved the toolbar icons, as confirmed by
  the user, but it did not restore the fact text.

### GDI bitmap tracing

`TEQUILA_RM12_BITMAP_TRACE=1` adds bounded `BitBlt` call logging and captures
large source/destination bitmaps. The first sampled capture was from the Home
screen; a later delayed sample captured the Edit Person dialog. The source and
destination screenshots have the same malformed fact rows. This rules out the
sampled final `BitBlt` copy as the point where the defect first appears. It
does not rule out earlier GDI operations or the D3D rendering that produced
the source bitmap.

### Edit Person paint isolated in the Wine trace

The full Wine trace gives a useful boundary for the failing dialog paint. At
`1152.946` seconds, `Edit Person` (`HWND 0x6007c`) begins `WM_PAINT` and gets
an 1880x1288 client DC. Wine's DirectWrite path looks up Tahoma and calls
`GetGlyphIndices` for a 9-character run; the paint then flushes the window
surface at `1153.025`. There is no `CreateAlphaTexture`/glyph-analysis call
and no D3D9 or D3D11 draw/copy in this paint interval. The three nearby
D3D11 indexed draws occur before the dialog paint and target 12x54/64x64
icon surfaces. This rules out the currently implemented D3D11 icon shader as
the source of the Details-row fragments; the remaining text is on the GDI or
DirectWrite-to-GDI route for this paint.

The Wine run did not enable Wine's `gdi` debug channel, so it does not identify
whether the row strings arrive through `ExtTextOut`, `TextOut`, `DrawText`, or
another GDI entry point. Tequila's `GDI-TEXT` trace was capped at the first 24
calls and omitted coordinates. `TEQUILA_GDI_TEXT_TRACE=1` now records up to
4096 text calls with the HDC/window, position, clip, font face/size, colors,
options, and string. The next matched capture should run Wine with
`WINEDEBUG=+gdi,+dwrite,+d3d11,+d3d` and Tequila with
`TEQUILA_GDI_TEXT_TRACE=1` plus `TEQUILA_DWRITE_DRAW_TRACE=1`, keeping the
same Edit Person window visible. The Direct2D trace includes DrawText and
DrawTextLayout bounds plus DrawGlyphRun baselines and em sizes.

### Small-glyph capture and atlas upload

The alpha trace saves the first 32 masks and up to 512 small-run masks under
`/tmp/rm12-dwrite-alpha-small-N.pgm`. In the latest Edit Person capture,
DirectWrite generated hundreds of nonempty masks at 24-pixel em size; the
saved small glyph images contain recognizable glyph coverage. This shows that
glyph analysis and CPU-side mask generation are running, but does not prove
that the masks land correctly in the GPU texture atlas.

The Edit Person Tequila capture logged 34 D3D11 indexed draws, 31 of which
reached the FireMonkey rasterizer. The sampled 12x54 alpha texture is the
toolbar overflow icon (and 48x48/64x64 samples are other UI icons), not the
fact-text glyph atlas. The saved D3D11 target dumps for those draws are black;
they do not contain the table text and therefore cannot validate the text
shader or texture-upload path. Although hundreds of small DirectWrite masks
are generated, their `CreateAlphaTexture` destinations are plain guest buffers
(`resource=None` in `DWRITE-ALPHA-DEST`). A separate
full Wine trace records 438 `Map`/`Unmap` pairs and 73 `CopySubresourceRegion`
calls, but no `UpdateSubresource` calls. The observed copies use a null source
box and zero destination offsets. Therefore the new boxed-update handling is
generic API correctness, not an evidenced glyph-atlas fix. It logs the first
128 updates when `TEQUILA_GRAPHICS_TRACE=1`, but that path was not exercised
in either captured run.

### Follow-up live capture (2026-10-24)

RootsMagic was relaunched with bounded text, graphics, and bitmap tracing.
Edit Person opened and received clicks, but the run produced no `GDI-TEXT`,
`GDI-MEMORY-TEXT`, `DWRITE-DRAW`, or `RM12-BITBLT-CALL` records for that
window. The D3D11 draws around the dialog still target 12x54, 48x48, and
64x64 surfaces. A newly captured 216x388 texture is a person-silhouette
image, not a fact-text atlas. The sampled 24-pixel DirectWrite alpha masks
are recognizable glyphs. These captures therefore still do not expose the
path that draws the broken Details rows, and no rendering change is verified.

The trace limit now samples small alpha masks periodically so later dialog
glyphs can be inspected. The GDI text trace also samples text drawn into
memory DCs and includes the selected bitmap handle. The last diagnostic run
ended with the X display connection closing before a useful memory-DC trace
was captured; the app is no longer running.

## Database read-only behavior

The database used in the repro is under
`/home/rodney/Documents/Genealogy/jose_luis/Jose_Luis.rmtree`, outside the
writable workspace. A launch confined to the workspace could read the file
but did not have sandbox write access, so RootsMagic opened the database as
Read Only. The file itself was not shown to be read-only by mode bits. A launch
with the required elevated filesystem access removed the Read Only title
status. This is independent of the table-rendering defect.

## Files, logs, and switches

The rendering implementation and current diagnostics are in
`crates/tequila-runtime/src/behaviors/graphics.rs` and
`crates/tequila-runtime/src/behaviors/paint.rs`. The glyph-ID rasterizer is in
`crates/tequila-gdi/src/font.rs`. The current investigation screenshots and
trace outputs were written under `/tmp`:

- `/tmp/rm12-current-edit.png` — latest Edit Person screenshot; lower Details
  text is still broken.
- `/tmp/rm12-bitblt-source-edit.png` and
  `/tmp/rm12-bitblt-dest-edit.png` — sampled Edit Person bitmap before and
  after `BitBlt`.
- `/tmp/rm12-current-dwrite-trace.log` — DirectWrite and bitmap trace from the
  run before small-glyph capture was added.
- `/tmp/rm12-alpha-contact.png` — contact sheet of the first 32 alpha masks;
  these are banner glyphs, not proof about the fact rows.
- `/tmp/rm12-dwrite-alpha-N.pgm` — first-run glyph alpha masks.

Diagnostic switches (sample caps as of 2026-10-26; several were raised this
session -- see "Exhaustive rendering-path elimination" above -- because the
old caps were exhausted by startup activity before Edit Person ever opened):

- `TEQUILA_DWRITE_ALPHA_TRACE=1` — save initial masks and periodic small-run
  masks, including glyph IDs, bounds, and coverage counts
  (`DWRITE-ALPHA-TRACE`); also gates `DWRITE-ALPHA-DEST`'s small-mask PGM
  dumps under `/tmp/rm12-dwrite-alpha-small-N.pgm`. The destination-resolution
  line itself (`DWRITE-ALPHA-DEST`) is unconditional, capped at 50,000.
- `TEQUILA_D3D9_TEXTURE_TRACE=1` — capture bounded D3D9 texture, target, and
  unlock samples. Produced zero output in every 2026-10-26 capture: this
  RootsMagic 12.1.2 session's Edit Person window uses D3D11, not D3D9.
- `TEQUILA_GRAPHICS_TRACE=1` — D3D11 device/context/texture/map/draw tracing
  (`D3D11-DEVICE`, `D3D11-CONTEXT`, `D3D11-TEXTURE-CREATE`, `D3D11-MAP`,
  `D3D11-FMX-DRAW`, `D3D11-DRAWINDEXED`, ...). Not combined with the other
  switches in any session before 2026-10-26.
- `TEQUILA_RM12_BITMAP_TRACE=1` — log and capture selected GDI `BitBlt`
  source/destination bitmaps (`RM12-BITBLT-CALL`, cap raised 48 -> 20,000
  this session).
- `TEQUILA_RENDER_TIMING=1` — enable the existing draw and render timing
  traces, including the bounded D3D9 draw trace.
- `TEQUILA_GDI_TEXT_TRACE=1` — record bounded GDI text calls with their
  coordinates, clip, font, colors, options, text, and selected bitmap for
  memory DCs (`GDI-TEXT`/`GDI-MEMORY-TEXT`); also gates several new traces
  added 2026-10-26 that share its on/off switch for convenience:
  `GDI-STRETCH-DIBITS`, `GDI-SET-DIBITS-TO-DEVICE`, `GDI-ALPHABLEND`,
  `WINDOW-LAYERED-UPDATE`, and `DWRITE-GLYPH-INDEX-CALL`/
  `DWRITE-GLYPH-INDEX-MISS` (`IDWriteFontFace::GetGlyphIndices`, cap 50,000).
- `TEQUILA_DWRITE_DRAW_TRACE=1` — record bounded Direct2D text targets,
  bounds, glyph-run baseline/em size, and text or glyph count
  (`DWRITE-DRAW`). Zero calls in every capture so far.

The combined invocation used for the 2026-10-26 session (adjust the person/
database path as needed):

```
tequila run --display linux --timeout-ms 300000 \
  --env TEQUILA_GDI_TEXT_TRACE=1 --env TEQUILA_DWRITE_DRAW_TRACE=1 \
  --env TEQUILA_GDIPLUS_TRACE=1 --env TEQUILA_DWRITE_ALPHA_TRACE=1 \
  --env TEQUILA_RM12_BITMAP_TRACE=1 --env TEQUILA_GRAPHICS_TRACE=1 \
  --env TEQUILA_D3D9_TEXTURE_TRACE=1 --env TEQUILA_RENDER_TIMING=1 \
  "<path to RootsMagic.exe>"
```

With every one of these traces now shown to be silent for this specific
content (see "Exhaustive rendering-path elimination" above), **another live
capture with this same switch set is not a useful next step** -- it has
already been tried multiple times this session with the same (negative)
result. The next move is either an OpenGL trace (unexplored), or
disassembling RootsMagic.exe's own Facts-grid paint routine directly (see
"Decompilation status" below).

## RootsMagic 12.1.2 update

The real install at `~/.wine/drive_c/Program Files (x86)/RootsMagic 12/` was
updated from whatever version preceded it to the current **12.1.2** (the
latest version `rootsmagic.com/download/rootsmagic-12` serves, confirmed
via `RootsMagic-12-Setup.exe`, 110.17 MB) on 2026-10-26. The in-app updater
cannot complete this itself under Tequila: `WinHttpSendRequest` is backed by
a real `curl` call (`crates/tequila-runtime/src/behaviors/web.rs`), not a
stub, so the update-check request itself can genuinely succeed, but
`RootsMagic.exe` ships `WebView2Loader.dll` and very likely uses an embedded
WebView2/Edge browser control for the actual "download this update" step,
which Tequila has no implementation of at all -- the in-app updater's UI
showed progress and then closed the app, but no file ever appeared anywhere
on the filesystem (checked the whole Wine prefix and the host's Downloads
folder). The installer itself (`RootsMagic-12-Setup.exe`) is also a 32-bit
PE, out of Tequila's scope (PE32+ /64-bit only, by the same boundary that
excludes RootsMagic 11); it was run under the user's real Wine prefix
instead (`WINEPREFIX=/home/rodney/.wine wine RootsMagic-12-Setup.exe`),
which 32-bit installers can use freely since only the resulting 64-bit
`RootsMagic.exe` needs to run under Tequila. A full copy of the pre-update
install was kept at `RootsMagic 12.bak-pre-12.1.2-update` in the same
directory before running the installer. The update genuinely changed the
binary (confirmed via `cmp` against the backup) and the broken Facts-table
rendering reproduces identically afterward.

## Exhaustive rendering-path elimination (2026-10-26)

A live, interactive session (the user clicking Edit Person's Facts table
directly, with Tequila run under `--display linux` on the real desktop and a
battery of diagnostic env vars) ruled out, with direct evidence, every
drawing-adjacent API Tequila implements as the mechanism that paints (or
fails to paint) the Facts table's Details text:

- **Classic GDI text** (`TextOut`/`ExtTextOut`/`DrawText`,
  `TEQUILA_GDI_TEXT_TRACE=1`): zero calls, for any window, across the whole
  session including repeated direct interaction with the Facts table.
- **GDI+** (`TEQUILA_GDIPLUS_TRACE=1`, new this session): zero calls.
- **Direct2D's high-level text methods** (`DrawText`/`DrawTextLayout`/
  `DrawGlyphRun` on `ID2D1RenderTarget`, `TEQUILA_DWRITE_DRAW_TRACE=1`): zero
  calls, despite the three call sites (`crates/tequila-runtime/src/behaviors/
  graphics.rs`'s `trace_dwrite_draw` callers) being reachable and otherwise
  exercised code.
- **Classic GDI bitmap transfer** -- `BitBlt` (`TEQUILA_RM12_BITMAP_TRACE=1`),
  `StretchDIBits` and `SetDIBitsToDevice` (new traces added this session,
  `GDI-STRETCH-DIBITS`/`GDI-SET-DIBITS-TO-DEVICE`, same env var): zero calls
  for any of the three, across the whole session.
- **`AlphaBlend`**: was **entirely unimplemented** (`msimg32.dll` was not even
  a registered module) before this session -- implemented for real
  (`crates/tequila-runtime/src/behaviors/figures.rs`, source-over compositing
  honoring `AC_SRC_ALPHA` and `SourceConstantAlpha`, reusing
  `Bitmap::blend_pixel`) and traced (`GDI-ALPHABLEND`). Zero calls, even with
  the real implementation live during a direct Edit Person capture -- ruling
  out "it's called but silently fails" as well as "it's unimplemented and
  skipped." Kept as a genuine, independently-correct addition regardless.
- **`UpdateLayeredWindow`**: a real, already-working Tequila implementation
  (confirmed by its own code comment to be RootsMagic 12's genuine mechanism
  for *some* popup), but never traced before this session (`WINDOW-LAYERED-
  UPDATE` trace added). Zero calls for the Edit Person window specifically.
- **D3D9**: zero calls of any kind (`TEQUILA_D3D9_TEXTURE_TRACE=1` and
  `TEQUILA_RENDER_TIMING=1`, both enabled together for the first time this
  session) -- this RootsMagic 12.1.2 session's Edit Person window uses D3D11
  exclusively, not D3D9.
- **D3D11 beyond small icons**: real, substantial D3D11 activity is present
  (`TEQUILA_GRAPHICS_TRACE=1`, also enabled together with everything else for
  the first time this session) -- `D3D11-MAP`, `D3D11-TEXTURE-CREATE`,
  `D3D11-FMX-DRAW`/`D3D11-DRAWINDEXED` all fire -- but every
  `D3D11-TEXTURE-CREATE` across every capture this session is a small icon
  size (12x54, 48x48, 64x64, consistent with the toolbar/UI icons identified
  in earlier sessions), never anything resembling a font atlas or a
  window-sized surface. The one large resource seen (`D3D11-BUFFER-CREATE`,
  ~3.67MB) is a `D3D11_BIND_VERTEX_BUFFER` buffer, not a texture.
- **DirectWrite glyph rasterization itself is correct**: `IDWriteFontFace::
  GetGlyphIndices` (newly traced this session, `DWRITE-GLYPH-INDEX-CALL`/
  `DWRITE-GLYPH-INDEX-MISS`) resolved over 20,000 calls with **zero** misses
  (no codepoint ever fell back to glyph 0/`.notdef`), ruling out "corrupted
  codepoints produce the wrong glyph" as the cause. The actual rasterized
  masks for the grid's own font size were visually inspected (`/tmp/rm12-
  dwrite-alpha-small-*.pgm`, converted to PNG and viewed) and are clean,
  correctly-formed letters (confirmed "C", "a", "A", "D" from different Facts
  rows) -- the DirectWrite rasterizer is not the bug.
- **`CreateAlphaTexture`'s destination never resolves to a tracked D3D9/D3D11
  resource** (`d3d9=None d3d11=None` in every `DWRITE-ALPHA-DEST` line, now
  uncapped past the first 32 -- raised to 50,000 this session after
  confirming the true total per-session count is only in the hundreds, not
  budget-limited). This matches the documented real Windows contract
  (`CreateAlphaTexture` just fills a caller-provided byte buffer; it has no
  concept of a GPU texture) and is **not** evidence of a bug by itself --
  what consumes that buffer afterward is still unobserved.
- **The DIB-section CPU/GPU sync mechanism is correct, not a gap**: audited
  `crates/tequila-runtime/src/behaviors/figures.rs`'s `sync_in`/`sync_out`
  and `paint.rs`'s `draw`/`snapshot` directly. Every memory-DC drawing
  operation and every snapshot read re-syncs against the DIB section's raw
  guest-heap pointer, so even if the guest writes pixels into that memory
  directly (bypassing GDI calls entirely), Tequila would still see fresh data
  the next time anything reads from that DC. `SelectObject`'s refusal to
  select a bitmap into a non-memory (window) DC was also checked and matches
  real Windows semantics, not a bug.

**Net effect**: the mechanism that paints (or fails to paint) this specific
grid's text does not go through any Tequila-traced drawing API at all. This
rules out nearly the entire previously-suspected surface. What's left,
roughly in order of plausibility: (1) an OpenGL canvas path (FireMonkey links
`FMX.Canvas.GPU`/OpenGL per the prior Wine research; never traced or even
checked for this app), (2) disassembling RootsMagic.exe's own Facts-grid
paint routine directly in Ghidra -- the doc's own "Decompilation status"
section below has said this is still not done for many sessions now, and
every other avenue being exhausted makes it the most likely next step to
actually move this forward, and (3) a bit-depth- or format-specific bug in
`tequila_gdi`'s DIB encode/decode (`Bitmap::decode_dib`/`encode_dib_lines`)
that only a less-common pixel format hits -- not checked this session.

### Bugs fixed along the way (independent of the Edit Person investigation)

- **A real integer-underflow panic**, pre-existing but never triggered before
  this session's live captures: `crates/tequila-runtime/src/behaviors/
  graphics.rs`'s `CreateAlphaTexture` destination-resolution code used
  `.then_some((..., texture_ptr - start, ...))`, and `then_some` evaluates
  its argument eagerly regardless of the condition -- so `texture_ptr -
  start` underflowed (panicking, in this overflow-checked build) for every
  non-matching `d3d11_resources`/`d3d9_resources` entry whose backing range
  starts above `texture_ptr`, not just the matching one. Reproduced live
  (`tequila: unhandled panic... attempt to subtract with overflow`, process
  aborted) once the trace's sample cap was raised past 32 (see below) made it
  likely to hit a non-matching entry. Fixed with lazy `.then(|| (...))`.
- **Three separate trace-budget-exhaustion bugs**, all the same shape: a
  global, process-lifetime sample counter capped low enough (32, 48, or 300)
  that ordinary startup/Home-screen/pedigree-view activity exhausted it
  before a dialog opened *later* in the session -- like Edit Person -- ever
  got a single sample logged. This is very likely why several of these
  diagnostics never actually produced useful output in *any* prior session
  despite being referenced as the "next capture" plan repeatedly. Raised
  `CreateAlphaTexture`'s destination-resolution cap (32 -> 50,000),
  `GetGlyphIndices`'s unconditional-call-sample cap (new this session, 300 ->
  50,000), and `BitBlt`'s `RM12-BITBLT-CALL` cap (48 -> 20,000).

## Decompilation status

The Edit Person paint routine has **not** yet been identified and decompiled
in Ghidra. Earlier work used `objdump` for other RootsMagic investigations,
including an access-violation site, but that is not a decompilation or trace
of the fact-table paint routine. No claim is made here that the dialog's
rendering routine has been found. Once runtime traces identify the relevant
component or callback, Ghidra can be used to follow its paint and text path.

## Verification and current conclusion

`cargo build -p tequila-cli` succeeds (three pre-existing, unrelated
warnings). `cargo test -p tequila-runtime --lib` / `-p tequila-cli` / `-p
tequila-window` all show results identical to the documented pre-existing
baseline (155/79/33 passed respectively, with `tequila-runtime`'s 4 and
`tequila-cli`'s 2 known failures unrelated to this investigation) -- nothing
in this session's changes caused a regression.

The 2026-10-26 session is the most thorough live elimination pass this
investigation has had: every drawing-adjacent API Tequila implements was
traced, live, during direct Edit Person interaction, and shown not to be the
mechanism (see "Exhaustive rendering-path elimination" above) -- including
several whose traces had never actually produced output in any prior session
because of sample caps that startup activity exhausted first (now fixed).
Confirmed unchanged after updating the real install to RootsMagic 12.1.2.
One real pre-existing bug (an integer-underflow panic) was found and fixed
along the way, and a genuinely missing Windows API (`AlphaBlend`) was
implemented for real, though neither turned out to be this bug's cause.

The rendering defect remains unresolved. With the GDI/GDI+/Direct2D/D3D9/
most-of-D3D11/BitBlt-family/`UpdateLayeredWindow`/`AlphaBlend` surface now
ruled out, the two most promising remaining directions are: an OpenGL trace
(FireMonkey links `FMX.Canvas.GPU`; never checked for this app), and
disassembling RootsMagic.exe's own Facts-grid paint routine directly in
Ghidra, which "Decompilation status" above notes has still never been done
across this entire investigation's history.
