# RootsMagic 12 Edit Person rendering investigation

Status: **unresolved**. Tequila still renders the lower Facts table's Details
text as tiny horizontal fragments. The app's right-side fact detail pane shows
the selected fact, so this is a rendering-path failure in the table, not
evidence that the selected person has no facts. The text is already malformed
in the bitmap captured before the final GDI `BitBlt`. No change so far is a
verified fix.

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

### D3D9 draw and texture tracing

Environment-gated traces were added for D3D9 draws, textures, render targets,
texture unlocks, and DirectWrite alpha textures. In the captured run:

- The Edit Person view uses a FireMonkey D3D9 path. Draw traces include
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

### Small-glyph capture, not yet run

The alpha trace originally saved only the first 32 masks, which were large
banner glyphs. The working tree now also saves up to 128 runs whose em size is
at most 16 DIP, under `/tmp/rm12-dwrite-alpha-small-N.pgm`, and logs their
bounds, glyph IDs, and nonzero coverage count. `cargo build -p tequila-cli`
succeeded after this instrumentation was added, with three existing compiler
warnings. **The running trace log predates this latest instrumentation**; a
clean launch with the rebuilt binary is still required to collect those small
masks. Do not infer their contents from the banner captures.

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

Diagnostic switches:

- `TEQUILA_DWRITE_ALPHA_TRACE=1` — save initial masks and, with the latest
  build, up to 128 small-run masks.
- `TEQUILA_D3D9_TEXTURE_TRACE=1` — capture bounded D3D9 texture, target, and
  unlock samples.
- `TEQUILA_RM12_BITMAP_TRACE=1` — log and capture selected large GDI
  `BitBlt` source/destination bitmaps.
- `TEQUILA_RENDER_TIMING=1` — enable the existing draw and render timing
  traces, including the bounded D3D9 draw trace.

For a useful next capture, close all RootsMagic windows, launch the rebuilt
Tequila binary with the DirectWrite and D3D9 switches, open Edit Person, and
keep the dialog open while collecting the trace. Confirm the new small-mask
files exist. Then follow one of those glyphs through texture creation/upload,
D3D9 sampling and blending, and render-target readback. Compare the same
operation in Wine. If the masks are intact but the target pixels are not,
inspect texture pitch/format, UVs, alpha test/blending, scissor/viewport, and
the FireMonkey projection. If the masks are already wrong, inspect the
DirectWrite face/run metadata, glyph bounds, DPI, and alpha-texture contract.

## Decompilation status

The Edit Person paint routine has **not** yet been identified and decompiled
in Ghidra. Earlier work used `objdump` for other RootsMagic investigations,
including an access-violation site, but that is not a decompilation or trace
of the fact-table paint routine. No claim is made here that the dialog's
rendering routine has been found. Once runtime traces identify the relevant
component or callback, Ghidra can be used to follow its paint and text path.

## Verification and current conclusion

`cargo build -p tequila-cli` succeeded after the latest diagnostic change
(three existing warnings). No automated tests were run for this rendering
investigation. The latest visual check **failed**: the lower Details text is
still unreadable. The exact failing stage remains unknown; the evidence only
places it upstream of the sampled final `BitBlt`, after the banner glyph masks
that were captured successfully, and within the broader text/D3D pipeline.
