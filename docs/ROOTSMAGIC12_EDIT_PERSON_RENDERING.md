# RootsMagic 12 Edit Person rendering investigation

**Current handoff (2026-10-28, session 8 — DirectWrite pool exhaustion fixed and visually verified).**
The Facts row collapse came from two monotonically allocated DirectWrite
pools. `CreateTextFormat` exhausted its 128-object pool first; after that pool
was enlarged, `CreateTextLayout` exhausted its 224-object pool. Both failures
returned `E_OUTOFMEMORY`. `FUN_14133b920` takes its failure path with an empty
rect, then its common epilogue adds 1 DIP to the bottom edge, producing the
observed `{0,0,0,1}` rect. This is why the earlier larger format pool only
moved the failure from hit 128 to hit 224.

The source now interns formats by size/weight/style/stretch and layouts by
text, format, dimensions, and GDI-compatible options. Identical objects are
reused across redraws. The layout arena is moved to `0x200000`, after the
existing 2 MiB graphics arena, and the reservation is expanded to 6 MiB with
capacity for 1,024 distinct layouts. The COM object pools no longer consume
one entry for each repaint.

Verification: `cargo build --release -p tequila-cli` succeeded with three
pre-existing warnings. A live probe at the helper return logged only normal
19-DIP rects and no collapsed rects. The rebuilt Edit Person Facts screenshot
shows all five Details rows fully readable. Capture:
`/tmp/rm12-layout-cache-check-edit-person.png`. The probe output is
`/tmp/rm12-layout-cache-check.log`.

**Prior handoff (2026-10-28, session 5 — caller clamp traced).** The direct
caller at `0x14134934b` copies its input rect from `[RBP+0x1d0]` to
`[RBP+0x1c0]`, then may clamp the copy's bottom edge using the float at
`[RBP+0x1bc]`. In one live capture, all 404 pre-copy source rectangles were
normal height (13.5–26 DIP); none were under 2 DIP. The 1 DIP height is thus
introduced by this clamp or the value it consumes, not by the source rect.

The value at `[RBP+0x1bc]` is an out parameter from a preceding call to
`FUN_141342ca0` at `0x141349291`. A probe at its return (`0x141349296`) captured
236 rows: ordinary source rectangles (13.5–56 DIP) had a clamp output of 0.
That is not the collapsed Details path. The later call at `0x141349616` is the
verified one that passes the adjusted rectangle into the grid element. A live
probe at its return (`0x14134961b`) captured 728 Details rows with
`[RBP+0x1c0]` exactly 1 DIP high (for example `[2,14.5,98,15.5]`) while
`[RBP+0x1bc]` remained 0. The source rect was 13.5 DIP high earlier at
`0x14134934b`. Thus the bad height is established before or during this later
call, independently of the zero clamp output. Current capture:
`/tmp/rm12-adjusted-rect.log`.

Next, probe the call instruction at `0x141349616`, with explicit re-arm at its
return `0x14134961b` and `TEQUILA_PROBE_HEIGHT_RBP_OFFSET=0x1ac` (no height
filter). The probe's float window will expose locals `[RBP+0x1ac..0x1d8]`,
including the branch selector at `+0x1b3`, adjusted rect at `+0x1c0`, and source
rect at `+0x1d0`, before the callee runs. This should tell whether the caller
has already written the 1 DIP rect or the callee does it.

`probe.rs` now supports `TEQUILA_PROBE_RBP_RECT_VALUE_OFFSET` to dump an inline
`TRectF` at `[RBP+offset]` and use its height for optional filtering. Release
build succeeded. The initial source/height capture is
`/tmp/rm12-precopy-rect.log`.

**Current handoff (2026-10-28, session 4 — live Details-row capture).**
This session verified repeated breakpoints and captured the Edit Person Facts rows. Read this section first, then the older
"Current handoff" below for the full characterization (which is unchanged).

### DirectWrite layout vtable collision found (2026-10-28)

`text_layout_entry` returned layout objects with the 24-entry generic
`RESOURCE_VTABLE`, but RootsMagic calls `IDWriteTextLayout::GetMetrics` and
`GetOverhangMetrics` at slots 60 and 61 (`+0x1e0` and `+0x1e8`). Since
`WRITE_FACTORY_VTABLE` starts at `RESOURCE_VTABLE + 0x100`, those reads
dispatched to unrelated factory slots 28 and 29. A separate 64-entry layout
vtable is now installed at `TEXT_LAYOUT_VTABLE`; its metrics methods write the
expected output structures. The first attempted location overlapped generated
code, was caught by a startup crash, and was moved to the unused `0x1f0000`
area before the successful build.

With the field offset corrected, a live `TEQUILA_GRAPHICS_TRACE=1` run showed
15-DIP text layouts returning 18-DIP heights (for example, “Marie Andersen”
returned 18). The Edit Person screenshot from that run still showed the
Details fragments, so this vtable defect is real but **not yet demonstrated
to cause the one-pixel element**. Startup exhausted the first 64-entry trace
sample budget before the Facts table was opened; a later markup-filtered
capture was started but did not produce a usable result. The current working
tree keeps the vtable correction, and the missing evidence is whether the
markup-bearing Details cells call this metrics path at all.

### Decision: the `--trace-file` approach was tried and abandoned as structurally blind

The flight recorder (`--trace-file <path>`, writes every event as NDJSON;
`crates/tequila-observe/src/recorder.rs`, `event.rs`) was evaluated as a way to
"diff the one wrong API return value" and rejected after measurement:

- **Volume:** a 30 s headless startup produced **2.75 GB / 5.48 M lines**
  (~183 k lines/s), 95 % of it `CRT.STRING`/`HEAP.*`/`TEXT.*`/`THREAD.ID` noise.
  The write path is a single global `Mutex<BufWriter>` serialized per import
  call, which would starve the paint thread during an interactive Edit Person
  capture (same failure mode as the sk4d probe).
- **Blind to out-params (decisive):** each `Event` records `arguments` (the
  integer register args + caller + symbol) and `result` = `{returned: <RAX>,
  exit_requested}` — i.e. **only the return register, never the caller's output
  buffer.** `WINDOW.RECT.GET` (GetClientRect/GetWindowRect, 20.8 k calls)
  therefore records only `returned: 0x1` (the BOOL); the actual `RECT` written
  to `*arg1` is invisible. The collapsed height is a dimension in an out-param,
  so the recorder cannot see it.
- **What *is* visible was clean:** APIs that return a dimension in RAX are
  captured. `SYSTEM.METRICS.GET` (GetSystemMetrics) was scanned across the whole
  trace — nothing anomalous (SM_REMOTESESSION=0, screen 1024×768 headless, no
  metric returning 1 into a layout). There is **no** `GDI.DEVICE.CAPS`
  (GetDeviceCaps), `TEXT.METRICS` (GetTextMetrics), or text-extent behavior at
  all — the grid does not measure via GDI.
- **Architectural reason it can't work:** FireMonkey draws the whole grid on one
  form HWND and computes per-cell layout in its own scene graph. The collapsed
  element height is computed *inside* FireMonkey and never crosses the Tequila
  import boundary — exactly what the exhaustive API elimination (below) already
  concluded. So no amount of boundary tracing, even enriched to capture
  out-params, is likely to surface this value.

(Behavior-frequency breakdown and the GetSystemMetrics scan were done with
streaming `grep`/`python3` over the NDJSON; the 2.75 GB smoke file has been
deleted. Re-running `--trace-file` for this bug is **not** a useful next step.)

### In-process software-breakpoint probe (`TEQUILA_PROBE_BP`)

The flight recorder cannot expose the FireMonkey-local rectangle, so the probe
patches guest code directly. It is armed from the `modules` process hook after
static modules are mapped and before TLS callbacks or the entry point.

A breakpoint hit restores the original entry byte, logs the registers and
`TRectF` at `rdx`, and sets a temporary `int3` at the function return address.
When the function returns, Tequila restores that byte and re-arms the entry
breakpoint. This avoids the runtime resume trampoline's missing EFLAGS restore;
setting TF through `request_resume` did not work. Both breakpoint and return
handling run in `EXCEPTION.FAULT` behavior, never in signal context. Another
thread can still pass the restored entry during the short disabled window.

**Code in the working tree:**

- `crates/tequila-runtime/src/behaviors/probe.rs` implements configuration,
  post-load arming, return-site re-arming, optional height filtering, and the
  register/stack/rectangle dump.
- `crates/tequila-runtime/src/behaviors/mod.rs` arms the probe from the
  post-load `modules` process hook. `seh.rs` routes probe-owned breakpoint
  faults to it and resumes them.
- `crates/tequila-host-linux/src/faults.rs` distinguishes `SIGTRAP` with
  `si_code == TRAP_TRACE` as `FaultKind::SingleStep`. The current probe no
  longer depends on that path; this remains a separate correctness fix.

**Settings:**

- `TEQUILA_PROBE_BP`: comma/space-separated hex guest addresses.
- `TEQUILA_PROBE_OUT`: output path; defaults to `tequila-probe.log`.
- `TEQUILA_PROBE_MAX`: maximum logged samples; defaults to 200000.
- `TEQUILA_PROBE_HEIGHT_MAX`: optional maximum `rdx` rectangle height to log.
- `TEQUILA_PROBE_KEEP`: ordinary samples retained before height filtering;
  defaults to 12.
- `TEQUILA_PROBE_RECT_STACK_OFFSET`: read the rectangle pointer from
  `[RSP+offset]`; otherwise the selected argument register is used.
- `TEQUILA_PROBE_RECT_REGISTER`: one of `rcx`, `rdx` (default), `r8`, or `r9`.
- `TEQUILA_PROBE_HEIGHT_RBP_OFFSET`: read a float at `[RBP+offset]` for
  filtering and record that float plus a small stack window.
- `TEQUILA_PROBE_RBP_RECT_POINTER_OFFSET`: also dump a rectangle pointer from
  `[RBP+offset]` for tracing upstream geometry.
- `TEQUILA_PROBE_RBP_RECT_VALUE_OFFSET`: dump a `TRectF` stored inline at
  `[RBP+offset]` and use its height for optional filtering.
- `TEQUILA_PROBE_REARM_AT`: explicit instruction address for re-arming after a
  hit when the current stack frame has no usable return address.

### Breakpoint cycle verification

A headless run at `0x140907170` with `TEQUILA_PROBE_MAX=50` wrote 50 hits and
continued until the requested 15-second timeout. Repeated hits confirm that the
return-site breakpoint restores and re-arms the entry breakpoint. An earlier
attempt to set TF through `request_resume` recorded only one hit; the resume
assembly does not restore EFLAGS. An attempted `iretq` workaround crashed and
was reverted.

### Live Edit Person capture

The interactive run used `TEQUILA_PROBE_BP=0x1402c4ba0`,
`TEQUILA_PROBE_HEIGHT_MAX=2`, `TEQUILA_PROBE_KEEP=12`, and
`TEQUILA_PROBE_MAX=100`. I opened Marie Andersen's Edit Person dialog in the
read-only `pockenthal.rmtree` database. The broken Details fragments were
visible in the lower Facts table; the screenshot is `/tmp/rm12-editperson-filtered.png`
and the log is `/tmp/rm12-row-probe.log`.

The log contains 94 samples: 12 ordinary startup samples with `h=48`, then 82
Details-grid samples with `h=1`. A representative Details rectangle is
`[2, 14.5, 448, 15.5]` (`w=446`, `h=1`); other collapsed widths include 126
and 96 px. This confirms the one-pixel rectangle is passed into
`FUN_1402c4ba0` before the text-control paint routine clips or draws it. The
48 px startup samples came through the same constructor but are from a different
UI element, so they are not a same-grid healthy-row control.

### Upstream call-site capture

A second live capture probed the verified virtual-call site `0x141343631`
inside the grid layout path, with `TEQUILA_PROBE_REARM_AT=0x141343637` and
`TEQUILA_PROBE_RBP_RECT_POINTER_OFFSET=0x450`. The explicit re-arm address is
the instruction immediately after the virtual call; this frame has no usable
return address on its stack. The capture produced 84 samples: 82 Details-row
calls had `h=1` both in the rectangle passed to the virtual method and in the
upstream rectangle pointer read from `[RBP+0x450]`. The two ordinary samples
had `h=16` in both places. Thus this layout method receives the collapsed
height already present; its adjustment does not create the one-pixel row.

The Ghidra label `FUN_141342be0` did not fire when probed, so it is not
established as the live method entry. The saved upstream pointer is a source
rectangle, but the code that constructs it (or supplies it to this grid path)
is still unidentified. The previous GDB stack scan was not a dependable way
to name callers. Continue from the verified call site and trace the data
producer of `[RBP+0x450]`; compare it with a healthy row in the same dialog.

### How to run the probe

```bash
# Re-arm smoke check
TEQUILA_PROBE_BP=0x140907170 TEQUILA_PROBE_OUT=/tmp/probe.log TEQUILA_PROBE_MAX=50 \
  ./target/release/tequila run --display headless --timeout-ms 15000 "<RootsMagic.exe>"

# Interactive Details-row capture
TEQUILA_PROBE_BP=0x1402c4ba0 TEQUILA_PROBE_OUT=/tmp/rm12-row-probe.log \
TEQUILA_PROBE_MAX=100 TEQUILA_PROBE_HEIGHT_MAX=2 TEQUILA_PROBE_KEEP=12 \
  ./target/release/tequila run --display linux --timeout-ms 600000 "<RootsMagic.exe>"

# Grid-call source rectangle capture
TEQUILA_PROBE_BP=0x141343631 TEQUILA_PROBE_REARM_AT=0x141343637 \
TEQUILA_PROBE_RBP_RECT_POINTER_OFFSET=0x450 \
TEQUILA_PROBE_OUT=/tmp/rm12-grid-callsite.log TEQUILA_PROBE_MAX=100 \
TEQUILA_PROBE_HEIGHT_MAX=2 TEQUILA_PROBE_KEEP=12 \
  ./target/release/tequila run --display linux --timeout-ms 600000 "<RootsMagic.exe>"
```

Everything from here down is the prior handoff and the full characterization —
unchanged and still the source of truth for the bug itself.

---

**Prior handoff (2026-10-28):** A live GDB session (reliable harness, see
below) traced the full value chain behind the one-pixel clip and **ruled out
DPI**. The Details cells are not mis-drawn and not mis-clipped by accident --
their actual **row/content height is a real value of exactly `1.0`**, while
width and column positions are computed correctly. The `1.0` is RootsMagic's
own grid row height for the Details ("comment"/HTML) rows; healthy cells in
the same dialog get correct heights (48/34/21 px) through the same machinery.
The remaining open question is *why the content-height measurement for the
Details rows resolves to ~1 under Tequila but ~20 under Wine* -- it is not
DPI, not the clip, and not a missing draw API.

## Live GDB findings (2026-10-28)

### DPI hypothesis tested and REJECTED

A session hypothesized the bug was Tequila reporting the real desktop's HiDPI
(`96 * round(scale_factor)`, e.g. 192, via
`crates/tequila-display-linux/src/lib.rs` `scale_for`) and honoring
RootsMagic's PerMonitorV2 manifest, while DPI-unaware Wine reports 96 on the
same display. **Disproved live:** running with `TEQUILA_SCALE=1` (so Tequila
reports 96, exactly like Wine) still reproduces the squashed Facts grid --
"everything is just smaller, works the same." The old note that "headless at
96 does not reproduce" was never an actual test of the Edit Person Facts grid
(only Pedigree text). DPI is not the trigger; the collapse is DPI-independent.

### The mechanism, confirmed by hardware watchpoint

The paint routine `FUN_140907170` clips the canvas to the control's own bounds
at `+0x44`(w)/`+0x48`(h)/`+0x4c`(x)/`+0x50`(y), then paints the (correct,
~20px) Skia paragraph into that strip. A Python GDB breakpoint on
`FUN_140907170` sampling those floats across a live Edit Person session
captured **530 collapsed cells, every one with `h == 1.000` exactly**, while
`w` varied correctly (446/222/126/96) and `x=2, y=14.5`. So horizontal layout
is right; only the height is frozen near 1.

A hardware **watchpoint** on a bad cell's `+0x48` (armed on first sight, fired
on dialog resize) showed the writers are FireMonkey's record/sync helpers, not
the text class:

- `FUN_14028e620` is the cell-record **constructor**; it seeds bounds from the
  constant `_DAT_142c67044 = {65535.0, 65535.0}` (an "unconstrained" sentinel,
  **not** 1.0) and `+0x58 = 1.0f` (a separate flag/field).
- `FUN_14028ee20(dest, src_float_ptr)` **copies** `{w,h}` (8 bytes at `+0x44`)
  from a source into the control -- so the `1.0` is propagated, not a default.
- `FUN_14000de60` is just `memset` (construction clear); a red herring.

### Tracing the source of the `1.0`

Backtrace of the `FUN_14028ee20` call (reliable immediate frames):
`FUN_14028ee20` <- `FUN_1402c4ba0` (+0xb5) <- an unlabeled text-control vtable
method at **`~0x901001`** (near the text-renderer vtable `0x140900730`).
`FUN_1402c4ba0` builds the cell record from a **rectangle** `param_2`:
`width = FUN_140027650(rect)`, `height = FUN_140027630(rect)`, then
`FUN_14028ee20(record, {width,height})`. The rectangle handed in by the
`~0x901000` method already has **height = 1** -- i.e. this is the grid's
**row height** for the Details rows. (Watching the source size directly is
unreliable: it is a reused stack scratch at `~0x7ffff24a82d0`, so writes to it
include unrelated reuse -- one false hit even landed in Tequila's own
`tequila_abi::import::dispatch`.)

### The grid builds a height-1 row rect (reliable), caller chain is not

The copy source is a `TRectF {left,top,right,bottom}` whose **`bottom - top`
is 1** (e.g. `top=14.5, bottom=15.5` -- exactly the observed clip). It is
built by `FUN_1402c4ba0`, which creates the cell record from that rect
(`width = FUN_140027650(rect) = right-left`, `height = FUN_140027630(rect) =
bottom-top`). A breakpoint on `FUN_1402c4ba0` fires reliably and always shows
`height = 1.0` for the Details cells. `FUN_1402c4ba0` has **no Ghidra-visible
callers** (vtable-dispatched), and it lives in the TMS grid code region
(`0x1413xxxxx`, near `FUN_1413afba0`, the cell-model text setter).

**Important tooling limit reached here.** Walking *above* `FUN_1402c4ba0` is
not reliable with these tools:

- GDB cannot unwind guest frames (no CFI), so `bt` is mostly garbage past
  frame 0.
- A hand-rolled stack scan for return addresses produces false positives
  (e.g. `0x141343637`, which is consistent across captures and even sits at
  `[RSP]` at `FUN_1402c4ba0` entry, decodes to the *middle* of a `mulsd` --
  it is **not** a call-return boundary). FireMonkey/Delphi uses non-standard
  call/exception frames, so `[RSP]` is not a plain return address here.
- Ghidra left most of the `0x1413xxxxx` grid region unlabeled, so
  "nearest-marker" address->function attribution is unreliable (it wrongly
  blamed `FUN_141342be0`; a breakpoint on that entry never fired during Edit
  Person). Treat any grid-function name derived that way with suspicion.

### Net conclusion and the clean way forward

The bug is **not** in drawing, clipping, DPI, or glyph rasterization. The
Details/"comment" grid rows (`tmsfmxcommentgridcellpopup`) are handed a
**row/cell rect of height 1** by RootsMagic's own TMS grid layout, so the
correctly laid-out 20px paragraph is clipped to a 1px strip. Width/columns
are correct, other rows size correctly, and the paint-path Skia paragraph
measures 20px -- so the collapse is specific to how the grid computes the
**Details row/cell height**, which deterministically resolves to 1 (it is
re-produced on every relayout/resize, so it is a wrong value, not a missing
trigger). Reliable static tracing bottoms out at `FUN_1402c4ba0`.

### Wine differential DONE -- height-1 is Tequila-specific (not a red herring)

The real Wine install was run under `winedbg --gdb --no-start --port N` with a
batch gdb client attaching the identical `break *0x1402c4ba0`. Key facts:

- RootsMagic maps at the **same base `0x140000000`** under Wine (no ASLR;
  bytes at `0x1402c4ba0` match the file exactly), so the same guest
  breakpoints work. `winedbg --gdb` exposes all PE modules to gdb cleanly.
- Wine's `FUN_1402c4ba0` produced **normal heights** (startup cells h=48, 36;
  `w>80` filter), and -- decisively -- the **Edit Person dialog rendered
  perfectly under Wine**: every Details row full height and readable
  (screenshot `wine-editperson.png`: Birth/Chr/Death/Burial with dates and
  places, ~20px rows). Under Tequila the identical rows are h=1.

**Conclusion: the height-1 collapse is Tequila-specific.** Same binary, same
grid code, same base -- Wine gives the Details rows real heights, Tequila
gives them 1. So RootsMagic's grid is collapsing these rows because of a
value Tequila supplies differently somewhere upstream of the rect it hands to
`FUN_1402c4ba0`. The remaining task is to diff that upstream value between the
two platforms (both harnesses now work and use the same addresses).

### Skia content measurement RULED OUT (2026-10-28)

To test whether the row height comes from a collapsed text measurement, a GDB
probe on `sk4d_paragraph_layout` (guest `0x180010ef0`, bootstrapped off the
first `FUN_140907170` hit because sk4d loads after the `run.rs:564` anchor)
read each paragraph's resulting height (`+0x238`) across a full Edit Person
session (open + resize). Result: **zero paragraphs measured < 6px; every one
was normal (17, 19, 23, 26px)**, with realistic longest-line widths. Combined
with the Facts paint paragraph already known to be 20px, this means **Skia
measures the content correctly under Tequila** -- the grid has correct content
heights and still assigns these HTML/"comment" rows a height of 1.

So the divergent value is **not text/measurement**. Ruled out now, in order:
DPI, Skia/text measurement, all drawing/clip APIs, glyph rasterization,
missing Win32/D3D entry points. The height-1 is produced by RootsMagic's grid
row-height math for the HTML-comment cells specifically (fixed cells get
correct heights -- 48/34/21 under Tequila, matching Wine's 48/36), from some
**non-text** input that differs between the platforms. (Note: the sk4d probe
is too heavy -- it starves the paint thread and renders Edit Person blank/slow;
use it only for this measurement question, not for interactive capture.)

**Best remaining reliable step:** a Wine-vs-Tequila differential on the
`FUN_1402c4ba0` arguments for the Details cell (it is a light breakpoint, no
blank-window issue): dump the rect plus the other args (`param_1` object
fields, `param_3`/`param_5`, which set cell attributes) under both platforms
and diff. If a non-rect input differs, that is the lead; if only the rect
height differs, the divergence is purely in the (overlapping-Delphi, not
statically walkable) grid row-height computation and will need a methodical
instruction-level Wine/Tequila trace.

### Refined picture: the ROW is fine, the content ELEMENT is collapsed (2026-10-28)

A light full-context capture at `FUN_1402c4ba0` (dumping the rect + all other
args + the `p1` object's first 0x70 bytes) for the wide cells showed it builds
BOTH kinds of cell in the Edit Person layout:

- `rect [18, 7, 548, 23]` -> h=16 (a correct cell/row).
- `rect [2, 14.5, 448, 15.5]` -> h=1 (collapsed). Its span `14.5->15.5` is the
  exact vertical center of the `7->23` row (center 15).

So **the row is a correct ~16px; the collapsed thing is the HTML content
element *inside* the row, sized to 1px and vertically centered.** That matches
the clip and the "microscopic text" symptom exactly.

Decisive for localization: **every `FUN_1402c4ba0` argument is identical
between the fine (h=16) and collapsed (h=1) cells** -- same `p1` object, same
vtable (`+0x00 = 0x1409010a8`), same attribute args (`p3`/`p5`/`p6`/...),
same `p1` fields (`+0x40=2.0, +0x48=1.0, +0x58=1.0, +0x68=1.0`). The *only*
difference is the pre-computed **rect height**. So the element height is
decided entirely upstream; the call boundary leaks nothing about its source.
The upstream computation is the overlapping-Delphi grid code that cannot be
reliably walked (confirmed again: `[RSP]` at `FUN_1402c4ba0` resolves
mid-instruction). The Wine arg-diff would only re-confirm "only the rect
differs," so it was not pursued further.

**Net:** the bug is an HTML-content-element auto-size producing height 1 inside
a correct row, under Tequila only, driven by a non-text value in the grid's
element-sizing math that no available tracing method can reach. Every other
hypothesis (DPI, Skia/text measurement, drawing/clip APIs, glyph raster,
missing Win32/D3D entry points, the `FUN_1402c4ba0` arg set) is eliminated.
A future attempt needs either an instruction-level recorded trace (gdb
`record`/reverse, if it can be made to work under the guest) of the element's
rect construction, or patient Delphi RE of the TMS grid's HTML-cell layout.

Gotchas for the Wine harness (for next session): RootsMagic loads WebView2/
Edge at startup, whose Chromium code fires an `int3` ("debugger detected") that
halts gdb -- the driver must survive foreign `SIGTRAP`s (loop past them, or
clear PEB.BeingDebugged) to get past startup to Edit Person. Filter
`FUN_1402c4ba0` by `w>80` (or the Details width) to skip the many `w=0`
sub-cells and keep the sample budget for the dialog.

### Reverse-debugging / unwinding attempts -- all defeated (2026-10-28)

To reach the upstream rect-height computation above `FUN_1402c4ba0`, every
available call-stack / history technique was tried against the collapsed
Details cell. All failed on the same hostile property of the TMS grid's
Delphi-generated code:

- **`[RSP]` return address:** `0x141343637` -- decodes mid-`mulsd`, not a
  call boundary.
- **Stack scan for return addresses:** false positives (values that look like
  code pointers but are data / mid-instruction).
- **Frame-pointer (rbp) unwind:** at `FUN_1402c4ba0` entry, `rbp=0x7ffff24a8300`,
  `[rbp+8]=0x141348644` -- but `0x141348644` points into a **UTF-16 string
  constant** ("...BACKGROUND..."), not code. The grid code does not keep
  standard rbp frames.
- **`record full` + reverse-watchpoint:** works in principle (records memory,
  so reverse watchpoints are valid), but the cell1->cell2 window is far too
  large; single-stepping froze RootsMagic so hard the window manager offered
  "Wait / Force Quit". Not usable for this app.
- **`record btrace` (Intel PT, low overhead):** `perf_event_paranoid` lowered
  to 1, btrace verified working on `/bin/true`. But on RootsMagic's heavily
  multi-threaded `continue` (constant thread create/exit in the log) gdb
  exited / detached after enabling it. btrace also records only branches, not
  memory, so reverse *watchpoints* don't work with it -- only `bt` (which needs
  the caller descent to have been recorded first) and `reverse-stepi`. Never
  got a clean run on this inferior.

Also note: after dozens of launch/kill cycles (compounded by a parallel codex
session debugging the same bug), the `--display linux` harness became
collision-prone -- stale/detached tequila processes held the display/log and
new launches failed to take over cleanly. `tequila run --display headless`
still starts RootsMagic fine, so tequila is healthy; it is the live X capture
loop that degraded. A fresh boot (or a fresh login session) is recommended
before the next live attempt.

### Bottom line / how to actually finish this

The bug is **completely characterized and confirmed Tequila-specific**: the
HTML content element inside the (correct ~16px) Details row is given height 1
and vertically centered (`element_top = row_top + (row_height-1)/2`, verified:
`14.5 = 7 + (16-1)/2`). The `1` is produced by RootsMagic's own TMS grid
element-sizing, from a non-text value that differs under Tequila. Every other
hypothesis is eliminated (DPI, Skia/text measurement, drawing/clip APIs, glyph
raster, missing Win32/D3D entry points, the full `FUN_1402c4ba0` arg set).

The single remaining unknown -- which instruction computes that `1` -- sits in
overlapping-instruction, non-standard-frame Delphi grid code that defeats every
unwinding method, in an app too multi-threaded for gdb's `record`. Realistic
ways to cross it in a future session (fresh environment):
1. **btrace with `set scheduler-locking step` + a tight window**, so only the
   layout thread runs during the recorded `continue` (avoids the multi-thread
   failure), then `bt`/`reverse-stepi` from the collapsed cell. The most
   promising, if the single-thread window doesn't deadlock on a cross-thread
   wait.
2. **A Tequila-side instrumentation hook**: since the value is in-process and
   Tequila controls the guest's memory, add a temporary hook that dumps the
   grid's row/element-height state, rather than trying to unwind.
3. **Patient manual RE** of the Delphi rect-builder starting from the one
   reliable anchor, `FUN_1402c4ba0`, following indirect/vtable calls by setting
   breakpoints and observing which fire (not by static disassembly).

### Original plan (now partly executed)

Run the identical `break *0x1402c4ba0` under the real Wine install
(which renders this dialog correctly; RootsMagic maps at the same
`0x140000000` base under Wine, so the same guest breakpoint works -- via
`winedbg --gdb RootsMagic.exe` + a gdb client). Two outcomes, both decisive:
- Wine's rect height is ~15-20 -> height-1 is confirmed the bug; the divergence
  is in the grid's row-height computation reading some value Tequila supplies
  differently. Compare the two platforms' inputs at `FUN_1402c4ba0` / the cell
  measurement to find it.
- Wine's rect height is *also* 1 -> height-1 is **not** the bug; the real
  difference is elsewhere (how the 1px strip is drawn/overflowed), which would
  redirect the whole investigation. Either way the ambiguity is resolved in
  one capture.

An alternative Tequila-side probe: instrument the comment-cell content-height
measurement (sk4d paragraph layout `0x180010ef0`, height `+0x238`) during Edit
Person and compare to the 20px paint path; and check whether an
auto-row-height re-measure/invalidation message is undelivered (relevant to
the recent TQ22a message-queue work).

### Reusable no-root GDB harness (works under `ptrace_scope=1`)

Attaching is blocked (`ptrace_scope=1`, no passwordless sudo), so launch
Tequila *as a child* of GDB. What finally worked, after several dead ends:

- Drive everything from a **Python `-x` driver** (`gdb -batch -x driver.py`).
  GDB's command-script multi-line blocks (`commands`/`python ... end`) are
  mis-parsed when the script resumes after a `run` stop ("unexpected token
  end"); a `.py` driver using `gdb.execute(...)` avoids this entirely.
- Anchor a guest-address breakpoint by first stopping at a **host** symbol
  that runs after the PE is mapped but before it executes:
  `break run.rs:564` (just before `run_image`); then `set language c` (so
  `*(int*)0x...` casts parse in guest frames with no debug info), then set the
  guest breakpoints at fixed base `0x140000000`.
- **`handle SIGSEGV nostop noprint pass` is required** -- RootsMagic/FireMonkey
  routinely trigger access violations its own SEH handles; without `pass` GDB
  steals them and the app dies at startup.
- Python `gdb.Breakpoint` subclasses whose `stop()` returns `False` log
  without halting the UI; hardware watchpoints (`WP_WRITE`) do work on guest
  addresses this way.
- Use absolute paths in a standalone launch script; stale GDBs sharing one log
  file caused much confusion.

See [`ROOTSMAGIC12_GHIDRA_HANDOFF_2026-10-27.md`](ROOTSMAGIC12_GHIDRA_HANDOFF_2026-10-27.md)
for the earlier (single-capture) handoff that this supersedes.

---

**Prior handoff (2026-10-27):** Ghidra analysis and a debugger-launched
capture have now narrowed the visible Facts-grid fragments to a one-pixel
clip rectangle applied by a RootsMagic text control before it paints a
20-pixel-high Skia paragraph. The underlying reason that this control's
height is one pixel is still unknown, and no Tequila fix has been made. This
new result supersedes older statements below that the app's paint path had
not yet been decompiled. See
[`ROOTSMAGIC12_GHIDRA_HANDOFF_2026-10-27.md`](ROOTSMAGIC12_GHIDRA_HANDOFF_2026-10-27.md)
for the evidence, paths, commands, mistakes, and next steps.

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

A same-day follow-up session (see "Reusable virtual-display harness, and
matching the real-Windows API footprint exactly" below) built a no-root,
fully scriptable reproduction harness (`Xephyr` + `python-xlib` + ImageMagick)
and, for the first time, captured the *identical* click sequence under both
Tequila and the real Wine install with matching trace channels. The result:
**real Windows shows the exact same "zero calls" footprint** for this
content (no GDI text, no D2D high-level text draw, no BitBlt family, D3D11
limited to two icon-quad draws, DirectWrite limited to the glyph-shaping/
rasterization calls Tequila already implements). This reframes the whole
investigation: Tequila is not missing a Win32/D3D entry point here, since
real Windows does not use one either for this content. The bug is far more
likely a wrong *value* somewhere in the pipeline Tequila already implements
(a dimension, stride, or metric fed to the untraceable in-process software
compositor both platforms rely on) rather than a missing implementation.

A continued pass the same day then tested that reframing directly against
the live repro (see "Byte-for-byte divergence hunt and one real fix
attempt" below): added tracing to every previously-untraced GDI
measurement API and found none of them are called either; found and fixed
a real, confirmed-called, completely unimplemented API
(`IDWriteFontFace::GetGlyphRunOutline`) -- but verified live, after the
fix, that it has **no effect** on the symptom and is not even called
during this specific repro. The API-divergence approach is now considered
exhausted; decompilation is the clear next step.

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

## Diagnostic-trace gating cleanup (2026-10-27)

Running RootsMagic 12 under Tequila with **no** trace env vars set still
dumped ~21,000 lines to stderr for a plain launch to the Pedigree view
(21,179 lines in a 45s headless run), because a large family of the
investigation's own diagnostics had been left printing *unconditionally*
(gated only by a per-process sample counter, not by any switch). This was
both runtime noise the user was seeing on every run and a real startup cost:
the dominant offender, `DWRITE-GLYPH-INDEX-CALL` (~20,600 of those lines),
sits on `IDWriteFontFace::GetGlyphIndices`, which is called tens of thousands
of times per screen, so every launch paid for that many `eprintln!` + format
+ locked-stderr writes, plus (for `DWRITE-ALPHA-DEST`) two mutex-locked linear
scans of the D3D9/D3D11 resource tables **per rasterized glyph**.

All of these are now gated and silent by default. Specifics:

- A cached `graphics_trace(state)` helper (`graphics.rs`, next to
  `d3d11_trace_enabled`) reads `TEQUILA_GRAPHICS_TRACE` once via `OnceLock`
  (checking both host env and the guest `--env`), so gating a 20k-call path
  costs a relaxed atomic load rather than a per-call `env_get` mutex lock.
  Every previously-unconditional `DWRITE-*` diagnostic
  (`DWRITE-GLYPH-INDEX-CALL`/`-MISS`, `-QI`, `-SCALE` text-format/SetDpi/
  glyph-analysis/texture-bounds/texture-data, `-GetFiles`,
  `-GetReferenceKey`, `-GetAlphaTextureBounds`, `-ALPHA-DEST`,
  `-CreateGlyphRunAnalysis`, `-GLYPH-RUN-OUTLINE`, `-FAMILY`, `-DEBUG`) now
  requires `TEQUILA_GRAPHICS_TRACE`. The dormant `D3D9-DEVICE`/`D3D10-DEVICE`/
  `D2D-DRAWBITMAP-missing` first-call traces are gated the same way (flag
  captured once at vtable construction, so no per-call cost).
  **Note:** this supersedes this document's earlier claim that
  `DWRITE-GLYPH-INDEX-CALL/-MISS` lived under `TEQUILA_GDI_TEXT_TRACE` -- in
  the code they were never actually gated at all; they are now under
  `TEQUILA_GRAPHICS_TRACE` with the rest of the DirectWrite diagnostics.
- `COM-ACTIVATE` (`com.rs`, `CoCreateInstance`/`CoCreateInstanceEx`
  activation) now requires a new `TEQUILA_COM_TRACE`.
- `FILE-DIALOG` (`common_dialog.rs`, every `GetOpenFileName`/`GetSaveFileName`
  -- exercised by RootsMagic for database open/import/export/media attach,
  and which echoed the user's real file paths to stderr) now requires a new
  `TEQUILA_FILE_DIALOG_TRACE`.
- `INPUT-CLICK` (`input.rs`) and `WINDOW-COMMAND`/`WINDOW-DISPATCH`
  (`window.rs`) fired on every click and every `WM_COMMAND`, so they flooded
  stderr during ordinary *interactive* use. Gated behind a new
  `input_trace_enabled()` (`state.rs`, `TEQUILA_INPUT_TRACE`), matching the
  existing `render_timing_enabled()` convention.

After the cleanup a plain headless launch emits 2 lines (the legitimate
`tequila: applied ... null-border compatibility guard` and the timeout
notice); `--env TEQUILA_GRAPHICS_TRACE=1` restores the full ~8k-line
DirectWrite trace, so the investigation workflow is unchanged. No behavior
other than stderr output changed; `cargo build -p tequila-cli` is clean (same
3 pre-existing warnings) and `cargo test -p tequila-runtime --lib` matches
the documented baseline (154 passed; the same ~10 load-sensitive GUI-sim
timeout failures, confirmed identical on a stashed baseline, i.e. not a
regression). Still ungated but **dormant for RootsMagic** (its FireMonkey
build uses the D3D11 canvas path, never D3D9 -- zero D3D9 calls in every
capture): the `D3D9-TRANSFORM`/`-VS-CONSTANTS`/`-RESOURCE`/`-TARGET`/
`-EDITOR-SURFACE-DUMP` draw traces in `graphics.rs`. They cost nothing here
and would only surface if the D3D9 backend ever activated; gating them with
`graphics_trace` is a loose end for a future pass.

This cleanup did **not** touch the Facts-table rendering defect itself, which
remains unresolved per the conclusion below. One incidental datapoint: in the
no-trace-env headless runs above, the captured `DWRITE-SCALE texture-bounds`
values for the Pedigree screen's glyphs (at the headless default
`system_dpi=96`, `pixels_per_dip=1.0`) have correct, non-collapsed heights
(e.g. `bounds=[0,-11,10,1] size=10x12`), consistent with the long-standing
observation that startup/Pedigree text renders fine and only the Edit Person
Facts grid (at the real desktop's HiDPI) is squashed -- i.e. this run did not
reproduce the defect and is not evidence either way about its cause.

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

## Reusable virtual-display harness, and matching the real-Windows API footprint exactly (2026-10-26)

A follow-up same-day session built a fully scriptable, no-root reproduction
harness and used it to run the *exact same click sequence* against Tequila
and against the real Wine install, captured under matching conditions for
the first time in this investigation's history.

### The harness

The host has no `Xvfb`/`xdotool` installed and no passwordless `sudo`, so
installing them was not an option. Instead:

- **`Xephyr :99 -screen 1920x1080`** — a nested X server that runs as an
  ordinary user (already installed; no root needed) and gives both Tequila
  (`--display linux`) and real `wine` a virtual display that never touches
  the user's actual desktop.
- **`python3 -m venv` + `python-xlib`** (installed with `pip install --user`
  into the venv, no root needed) — an `XTest`-based synthetic click/
  move script (`/tmp/rm12-xinput.py` in that session's scratch space) sends
  real mouse events to `:99` only.
- **ImageMagick's `import -window <id>`** (already installed) — screenshots
  either the whole virtual screen or a specific window by id.
- New top-level windows spawn off-screen or tiny by default under Xephyr
  (observed at both negative coordinates and a ~280x260 default size); move/
  resize them into view first with a one-line `python-xlib`
  `window.configure(x=, y=, width=, height=)` call, then screenshot.

This combination reproduced the broken Facts-table rendering on demand,
screenshot-verified, with no live human interaction and no risk to the
user's real session — a capability this investigation did not have before
(every prior live session needed the user physically present to click).

### Sharper visual characterization

Zooming into the broken cells (`convert -crop ... -resize 400%`) shows the
defect is **not** the "short dotted/dashed fragments" description used
throughout this document until now. It is **glyphs with normal horizontal
spacing and advance widths, squashed to only a few pixels of vertical
height** — consistent with a near-zero Y-scale applied somewhere between
correct glyph rasterization and final compositing, not stride/row
corruption shuffling pixels sideways. This matches the user's own
description of the symptom as "microscopic" text rather than garbled text.

### The real-Windows oracle shows the identical "zero calls" footprint

The same click sequence (Edit menu → Edit person) was run against the real
install under `wine` on the same `:99` display, with
`WINEDEBUG=+gdi,+d3d11,+d3d9,+dwrite,+d2d`. Isolating the trace delta for
opening Edit Person (~767,000 lines, dominated by one-time font-fallback
startup noise) and tallying by function:

- **`gdi` channel (1,581 lines, 7 distinct functions)**: `NtGdiExtGetObjectW`,
  `alloc_gdi_handle`/`free_gdi_handle`/`NtGdiDeleteObjectApp` (handle
  bookkeeping), `SelectObject`, `GetObjectW`. **No `ExtTextOut`, `TextOut`,
  `DrawText`, `BitBlt`, or `StretchDIBits` of any kind.**
- **`d3d11` channel (365 lines)**: exactly **2** `DrawIndexed` calls
  (`index_count 6` each — one textured quad, matching Tequila's own
  icon-quad shape) and exactly **3** `CreateTexture2D` calls, all with a
  CPU-write `Map`/`DrawIndexed` pattern matching Tequila's existing icon
  path. **Nothing resembling a text atlas or window-sized surface** — the
  same conclusion this document already reached for Tequila, now confirmed
  independently for real Windows.
- **`dwrite` channel**: the only non-boilerplate activity is
  `GetGlyphIndices` (1,025 calls), then `CreateGlyphRunAnalysis` (107) →
  `GetAlphaTextureBounds` (80) → `CreateAlphaTexture` (27) — **the exact
  same glyph-shaping-then-rasterize pipeline Tequila already implements**,
  called in the same order. **No `DrawGlyphRun`, no `IDWriteTextLayout`
  method of any kind, no `DrawText`/`DrawTextLayout`.**

**This is the most significant finding of this investigation to date.**
Every "zero calls" result this document has accumulated for Tequila (GDI
text, D2D high-level text draw, BitBlt family, meaningful D3D11 textures)
is now confirmed to be **correct, Windows-matching behavior**, not a
Tequila implementation gap — real Windows's FireMonkey/Skia canvas
composites rasterized glyph coverage onto its window surface through pure
in-process memory writes that no Win32 trace channel can see, on both
platforms alike. The practical implication: **hunting for a missing or
mishandled Win32/D3D entry point is very unlikely to be the fix.** The bug
is much more likely a wrong *value* Tequila hands back somewhere in the
traced part of the pipeline it already implements — a dimension, stride,
pitch, or metric — that the untraceable software compositor on the Tequila
side then uses to place pixels differently than the same compositor does
on real Windows. Candidates not yet individually eliminated:
`GetAlphaTextureBounds`/`CreateAlphaTexture`'s reported bounds and buffer
layout for *this specific* grid's font size (the alpha masks visually
inspected so far, in this and prior sessions, were spot checks, not an
exhaustive per-call audit against Wine's `GetAlphaTextureBounds` values
line-for-line), and `IDWriteFontFace::GetDesignGlyphMetrics`/`GetMetrics`
(both called 76+79 times in the Wine trace; Tequila's own implementation
was not re-audited this session).

### Two specific hypotheses checked and ruled out this session

- **DirectWrite `IDWriteTextLayout`/`IDWriteTextFormat` objects share a
  24-slot `resource_vtable`** (`crates/tequila-runtime/src/behaviors/
  graphics.rs`, `text_layout_entry`/`resource_vtable` construction) with
  completely different real-interface meanings at the same slot numbers
  (e.g. slot 15 is `CreateTextFormat` on the factory but `GetFlowDirection`
  on a real `IDWriteTextLayout`), and none of `IDWriteTextLayout`'s own
  methods (`Draw`, `GetMetrics`, `GetLineMetrics`, `SetMaxWidth/Height` —
  all at slot ≥28, past the allocated array's length) are implemented at
  all. This is a real, independently-valid architectural gap worth fixing
  eventually, but a fresh Tequila trace with full tracing enabled
  (`TEQUILA_GRAPHICS_TRACE=1` plus the `logged_no_op` instrumentation
  already in the code) shows the app never calls slots outside the
  implemented 0–23 range on these objects during this exact repro — so it
  is **ruled out as this bug's direct cause**, though still worth fixing.
- **D3D11's glyph-atlas upload path** (`d3d11_update_resource` in
  `graphics.rs`, implementing `UpdateSubresource`): read closely for a
  stride/pitch bug in the per-row copy loop (the natural place for a
  Y-squash to be introduced). The row-by-row copy correctly uses the
  source's own pitch for reads and the destination resource's own pitch for
  writes, offset by the update box's `top`/`left`. No bug found by
  inspection, and (per the real-Windows trace above) this path is not
  reached for text content on either platform regardless.

### An independently-reproducible, unrelated blank-rendering bug

While building click sequences to reach Edit Person, the top toolbar's
**Edit dropdown menu** (a different control, `FMTCustomPopupForm`) was
found to render **completely blank** under Tequila (`--display headless`,
confirmed both via `--dump-frame` and via the Xephyr harness) despite
`DWRITE-GLYPH-INDEX-CALL` firing correctly for every menu item's text
("Edit person", "Delete", "Unlink", ...). Uniquely among every capture in
this entire investigation's history, this is the **first time a
window-sized (238x296, matching the popup's own size) D3D11 texture** was
observed being created, CPU-mapped, and run through the `D3D11-FMX-
PIPELINE`/`D3D11-FMX-DRAW` composite-quad path
(`crates/tequila-runtime/src/behaviors/graphics.rs`) — every other capture
in this document's history saw only small icon-sized textures. The popup's
content never reaches the dumped frame regardless. This was not chased to
a root cause and may or may not share a mechanism with the Facts-grid bug;
it is a separate, cleanly reproducible lead for a future session. Repro:
open RootsMagic 12 under Tequila, select a person in the Pedigree view
(selected by default on launch), click the **Edit** menu in the toolbar.

### OpenGL: added tracing, inconclusive

`crates/tequila-runtime/src/behaviors/opengl.rs` had a real but entirely
untraced `wglCreateContext`/`wglMakeCurrent`/`SwapBuffers` implementation,
plus one *unconditional* `eprintln` on every `wglGetProcAddress` call
(`"ROOTSMAGIC-WGL-PROC"`, no env-var gate — a pre-existing smell). This
session added `TEQUILA_OPENGL_TRACE`-gated tracing to all four entry
points, matching the project's established trace-switch pattern, and
folded the previously-unconditional `wglGetProcAddress` logging under the
same new switch. `cargo build -p tequila-cli` succeeds (same 3 pre-existing
warnings, none new). **This was not exercised against a live capture this
session** (time was spent on the higher-value Wine differential capture
instead) — whether RootsMagic's Edit Person dialog ever calls
`wglCreateContext` remains unconfirmed by direct observation, though the
real-Windows D3D11 trace above (exactly 2 icon-quad draws, no GL-adjacent
activity) makes an OpenGL-based text path for this content look unlikely
regardless.

### Verified: no regression

`cargo build -p tequila-cli`: 0 errors, 3 pre-existing warnings (none new).
`cargo test -p tequila-runtime --lib -p tequila-cli -p tequila-window`,
run twice (once under heavy concurrent background load, once without):
pass counts matched the documented baseline (155/79/33) with the same
known-flaky failures either way (a handful of this suite's GUI-simulation
tests have internal timeouts sensitive to machine load — their fail count
varied 9–10 across the two runs, but identically with or without this
session's `opengl.rs` change, confirming it is pre-existing flakiness, not
a regression).

## Byte-for-byte divergence hunt and one real fix attempt (2026-10-26, continued)

Following the real-Windows-footprint-matching session above, a continued
same-day session took its own advice: instead of further narrowing which
Win32 API is missing, it audited whether the APIs Tequila *does* implement
in this pipeline return values that could plausibly cause a near-zero
reported glyph/line height, checking each one live against the running
repro rather than by inspection alone. All of the following were tested
empirically, not just reasoned about:

- **GDI text-measurement calls** (`GetTextMetricsA/W`, `GetTextExtentPoint32A/W`,
  `GetTextExtentExPointA/W` in `crates/tequila-runtime/src/behaviors/
  text.rs`) had **no tracing at all** before this session -- a real gap,
  since every prior "zero calls" finding in this document was about
  *drawing* calls, never measurement calls. Added `TEQUILA_GDI_TEXT_TRACE`-
  gated tracing (`GDI-TEXT-METRICS`/`GDI-TEXT-EXTENT`/`GDI-TEXT-EXTENT-EX`)
  to all of them and re-ran the live repro: **zero calls**. This app does
  not use classic GDI measurement for this content either, consistent with
  everything else already established about it bypassing GDI entirely.
- **`GetFontData`** (same file): a code comment already in the source claims
  "RootsMagic's Skia text bridge uses this to obtain font tables for
  shaping" -- a plausible route for Skia to compute its own line-height
  from raw `hhea`/`OS2` table bytes, independent of any DirectWrite metric
  call. Added tracing (`GDI-GET-FONT-DATA`) and re-ran: **zero calls**. Not
  exercised in this repro; this specific path is not the mechanism (at
  least not for this capture).
- **`IDWriteFontFace::GetGlyphRunOutline`** (vtable slot 14): **confirmed
  called live** by the real app (`DWRITE-DEBUG font_face[14]`, a slot this
  document had not previously identified by name) and **confirmed
  completely unimplemented** -- it fell through to the generic
  `logged_no_op`, which returns `S_OK` without ever touching the
  guest-supplied `IDWriteGeometrySink`. This looked like the strongest lead
  of the session: a real API, confirmed exercised, confirmed to silently
  report "this glyph has no geometry at all" to any caller that measures a
  run's extent by walking its outline rather than by rasterizing it.
  **Implemented it for real** (`crates/tequila-runtime/src/behaviors/
  graphics.rs`, `font_face_vtable[14]`): for each glyph in the run, computes
  its real design-space bounding box (same `ttf_parser`/`host_font()` data
  `GetDesignGlyphMetrics` already uses), and reports it to the sink as a
  single filled, closed rectangle figure via real calls back into the
  guest's `BeginFigure`/`AddLines`/`EndFigure` vtable methods (using the
  existing `window::call_guest` mechanism already used elsewhere for
  dialog procs and enum callbacks; a new fixed scratch region,
  `GEOMETRY_SINK_SCRATCH_OFFSET`, stages the `AddLines` point array in
  guest memory since that method takes a pointer, not inline values). This
  is not pixel-accurate glyph geometry (lines approximate what should be
  curves) but is geometrically correct in *extent*, which is what an
  extent measurement derived from it would need.
  `cargo build -p tequila-cli`: clean, same 3 pre-existing warnings.
  `cargo test -p tequila-runtime --lib`: 154 passed, same flaky-under-load
  failure set as the undisturbed baseline (re-confirmed by running the
  suite both right before and right after this change) -- no regression.
  **Re-ran the live capture to check visually: no change.** The two Facts
  rows are pixel-identical to before the fix (confirmed by diffing zoomed
  crops of both captures). More tellingly, **`GetGlyphRunOutline` was not
  even called** during this specific repro of opening Edit Person -- the
  one live call this document ever observed for this symbol must have come
  from different content (something else on the Pedigree/startup screens,
  given the global once-per-process dedup in `logged_no_op`). **This rules
  it out as the Facts-grid mechanism specifically**, though the
  implementation is kept (not reverted) since it is independently correct
  behavior for whatever *does* call it, verified safe, and a strict
  improvement over silently reporting empty geometry.

**Net effect of this continued session**: every metric- or measurement-
providing API Tequila implements in this pipeline has now been checked
live against this exact repro and either (a) shown not to be called at all
for this content, or (b) shown to return values indistinguishable from
correct (D3D11's `UpdateSubresource` pixel-copy math, read closely, has no
stride bug; `GetDesignGlyphMetrics` was already in place and visually
spot-checked as correct in the prior session). The one genuine gap found
and fixed (`GetGlyphRunOutline`) does not affect this symptom. **The
divergence-hunting approach across traced Win32/DirectWrite APIs has now
been exhausted as far as is practical without a disassembler**: the bug
almost certainly lives inside RootsMagic.exe's own Skia-based compositing
code, operating on values or a code path this investigation cannot observe
by tracing Windows API boundaries alone. Ghidra/objdump decompilation of
that routine (see "Decompilation status" below, never yet attempted across
this entire investigation) is the only remaining concrete next step; this
session did not attempt it due to no Ghidra installation being available
and the time already spent.

## `GetMetrics`/`host_font()` hardcoding checked and ruled out (2026-10-26, continued)

One more specific, cheap-to-check lead: `host_font()` (`graphics.rs`) is a
single process-wide `OnceLock` backed by a *hardcoded*
`Font::create(-16, 0, 400, false, false, false, 0, "Segoe UI")`, used by
`write_font_metrics` to answer `IDWriteFontFace::GetMetrics`/
`IDWriteFont::GetMetrics` for literally every font object the guest ever
creates, regardless of the family/weight/size actually requested -- and
this document's own earlier Wine trace identified this control's real font
as Tahoma, not Segoe UI. Worth checking given the vertical-only symptom,
and also worth checking whether the `resource_vtable` slot-collision this
document already found for `IDWriteTextLayout`/`IDWriteTextFormat` objects
(`resource_vtable[8]`/`[11]` both point at this same `get_metrics` closure,
but on a *real* `IDWriteTextFormat` those slot numbers are
`SetIncrementalTabStop`/`GetTextAlignment`, not `GetMetrics` -- a type
confusion, not just a missing feature) is actually exercised for this
content, since `resource_vtable[5,6,9]` (real `SetWordWrapping`/
`SetReadingDirection`/`SetTrimming`) were already confirmed called on a
`TextFormat` object in this exact repro.

Added tracing to the `get_metrics` closure logging the raw `this` pointer
(so a text-format/layout object's address, which lives in a distinct,
non-overlapping offset range from the font/font-face singletons, would be
immediately visible) and re-ran the live repro with `TEQUILA_GRAPHICS_TRACE=1`
through the same open-Edit-Person click sequence used throughout this
session. **Result: zero calls, total, for the entire session** (startup
through Pedigree through opening Edit Person) -- `IDWriteFontFace::
GetMetrics`/`IDWriteFont::GetMetrics` is never invoked at all for this
content, on either the legitimate font objects or (confirming the
slot-collision is not exercised here) the text-format objects. Both the
hardcoded-font-identity concern and the vtable-collision concern are
therefore **ruled out** for this specific bug -- not because the values
would be correct, but because the call never happens. This continues the
pattern established by every other metrics/measurement API check this
session: nothing that determines this control's vertical layout goes
through a traced DirectWrite or GDI call at all.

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
ruled out -- confirmed to be ruled out on real Windows too, for the same
reason (not that Tequila lacks an implementation, but that this content
never uses those APIs on either platform) -- and, as of the same-day
continued session, every metric/measurement API in the pipeline either
confirmed not called for this content (GDI `GetTextMetrics`/
`GetTextExtentPoint32`/`GetTextExtentExPoint`, `GetFontData`) or checked
and found correct (`GetDesignGlyphMetrics`, D3D11 `UpdateSubresource`), **a
real gap was found and fixed (`GetGlyphRunOutline`) and verified, live, to
not be the cause either** -- the API-divergence approach this document has
pursued across two full sessions now is considered exhausted. The
remaining path is disassembling RootsMagic.exe's own Facts-grid paint
routine directly in Ghidra or `objdump` (see "Decompilation status" below,
never yet attempted across this entire investigation's history), since the
actual compositing step is, on both platforms, inside the guest binary's
own code (almost certainly Skia, per existing code comments in
`graphics.rs`) rather than anything externally callable. No Ghidra
installation is available on this machine; standing one up (or using
`objdump`-based manual disassembly, as prior unrelated investigations in
this codebase have done) is the concrete next step for a future session.
