# RootsMagic 12 Edit Person rendering investigation

Status: **fix implemented; visual verification pending**. The latest confirmed
Edit Person screenshot before this change showed the fact table's Details text
as small horizontal fragments/dots. DirectWrite glyph runs were being mapped
from glyph IDs back to guessed Unicode characters before rasterization. The
DirectWrite path now rasterizes the original glyph IDs from the selected font
face. The app has been relaunched, but the Edit Person dialog did not reopen
automatically, so this change is not yet confirmed in that table.

## What was changed

- Added D3D10/IDXGI interface handling for `QueryInterface` and the
  `IDXGIDevice -> IDXGIAdapter -> IDXGIFactory` parent chain. RootsMagic asks
  for these interfaces while selecting its graphics path.
- Added Direct2D bitmap support for creating bitmaps, copying pixel data, and
  drawing bitmaps with filtering and alpha handling.
- Expanded the D3D9 software path with render-target/backbuffer tracking,
  surface views and readback, `Present`, resource format/pitch handling,
  fixed-function triangle drawing, blending, glyph alpha handling, and
  `DrawPrimitive` as well as `DrawIndexedPrimitive`.
- Added D3D9 vertex shader constant and transform capture. A narrowly matched
  FireMonkey 2D projection is applied to large render targets. This experiment
  built, but the Edit Person fact rows remained broken in the visible check.
- Added an atomic dispatcher `try_wait` path for non-blocking critical-section
  acquisition, avoiding a process-wide wake on failed acquisition.
- Made scripted `--click` wait for a visible surface, since RootsMagic can
  create its first surface after the original fixed delay.
- Added environment-gated bitmap capture around large GDI `BitBlt` calls and
  bounded D3D9 cache dumps for tracing. These are diagnostic aids, not a fix.
- Added glyph-ID-based TrueType rasterization and routed both DirectWrite
  glyph-run rendering paths through it. This removes the lossy glyph-ID to
  Unicode reverse lookup for shaped text. Fallback rendering still uses the
  old mapping if the font data cannot be loaded.

## What the traces established

- RootsMagic 12 uses a FireMonkey D3D9 path for the editor. The trace shows
  `DrawIndexedPrimitive` calls into a 410x484 render target with 64x64, 48x48,
  and 12x54 textures. The D3D9 path emits no corresponding unimplemented-call
  or runtime error in the captured run.
- The 12x54 texture that looks like three dots is the toolbar overflow icon,
  not the fact text. Preserving alpha made the plus/trash/overflow icons look
  correct; the user confirmed this visual improvement.
- A large GDI bitmap copied during startup was identical before and after
  `BitBlt`. That capture was from the home view, so it does not prove the
  editor's GDI path is correct. The editor's visible defect remains upstream
  of the final displayed pixels.
- The D3D trace records 2D projection constants and glyph-sized quads. The
  current targeted projection experiment did not fix the fact table, so the
  remaining fault is not established. The next investigation should capture
  the 64x64/48x48 source textures used by the editor rows and follow their
  upload/readback into the render target, comparing the same operation under
  Wine.

## Reproducing the diagnostics

Launch the Tequila build with `TEQUILA_RENDER_TIMING=1` to collect the D3D9
draw, target, glyph, and DirectWrite traces. Set `TEQUILA_RM12_BITMAP_TRACE=1`
to write a bounded large-bitmap source/destination capture under `/tmp` during
GDI `BitBlt`. The bitmap captures are raw BGRA files; use the dimensions in the
filename when viewing them. Keep the editor open on the facts page while
collecting a trace.

The code builds with `cargo build -p tequila-cli` (three existing compiler
warnings). The latest build succeeded. No automated tests were run for this
investigation. Visual verification still requires reopening Edit Person and
checking that Details text is readable.
