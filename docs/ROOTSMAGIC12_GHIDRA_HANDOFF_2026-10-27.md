# RootsMagic 12 Facts-grid rendering: Ghidra handoff

**Date:** 2026-10-27  
**Status:** Cause narrowed substantially; no fix yet.  
**Primary investigation log:** [ROOTSMAGIC12_EDIT_PERSON_RENDERING.md](ROOTSMAGIC12_EDIT_PERSON_RENDERING.md)

This note is a session handoff. It records the Ghidra/decompilation work,
the debugger capture, what failed, and the next exact question to answer.
The primary investigation log above contains the much longer history of
Tequila graphics, DirectWrite, GDI, D3D, DPI, Wine comparison, and previous
experiments. Some of that older log says Ghidra had not yet been used; that
statement is stale as of this follow-up.

## Current result in one paragraph

The Facts-grid Details text is being passed to Skia paragraph painting and
has sane layout metrics: about 20 px high, with a maximum width around
260–280 px. Immediately before drawing, RootsMagic's own text-control paint
routine applies a canvas clip box only **1 px high**. The live box was
`[2, 14.5, 224, 15.5]` (width 222, height 1). The paragraph's normal 20 px
height clipped to that 1 px strip matches the fragments visible in the
dialog. This is a strong explanation, not yet a complete root-cause proof:
we have not found who sets the control's height to `1`, and have not made a
Tequila code change.

## User-visible symptom and scope

- RootsMagic 12's Edit Person dialog opens in Tequila, but the lower Facts
  table's Details text appears as tiny horizontal/dashed fragments. The
  selected fact's information is present in the right-side pane, so the
  immediate issue is painting/clipping in the table.
- Other UI text and the right-side pane render normally. The latest live
  debugger screenshot showed Marie Andersen's Edit Person dialog and the
  same broken Facts rows.
- The reproduction database path displayed by RootsMagic is
  `C:\users\rodney\Documents\Genealogy\pochenthal\pockenthal.rmtree`.
  No database writes were made by this diagnostic session.

## Ghidra installation, input files, and outputs

Ghidra is installed at:

```text
/home/rodney/Applications/ghidra_12.1.4_PUBLIC/
```

The decompilation workspace is:

```text
/home/rodney/Documents/ghidra-projects/rootsmagic12/
```

Files already decompiled there:

| Input | Decompiled C output | Approximate size |
|---|---|---:|
| `RootsMagic.exe` | `RootsMagic_decompiled.c` | 118 MB |
| `sk4d.dll` | `sk4d_decompiled.c` | 62 MB |
| `pdfium.dll` | `pdfium_decompiled.c` | 32 MB |
| `WebView2Loader.dll` | `WebView2Loader_decompiled.c` | 602 KB |

There are Ghidra projects under `ghidra-projects/` (`RootsMagic`, `Sk4d`,
`pdfium`, and `WebView2Loader`, each with `.gpr` and `.rep` files), the
export script `ghidra_scripts/ExportDecompilation.java`, and the launcher
`run_ghidra_decompile.sh`.

The Ghidra copy of `RootsMagic.exe` in this workspace is an analysis input,
not the licensed current application. Launching that copy previously caused
a registration prompt. Use the installed 12.1.2 executable for live runs:

```text
/home/rodney/.wine/drive_c/Program Files (x86)/RootsMagic 12/RootsMagic.exe
```

The directory name looks like a 32-bit install location, but the executable
itself is 64-bit. `file` reports `PE32+ executable (GUI) x86-64`, and
`objdump -f` reports `pei-x86-64`, for both the installed executable and
the Ghidra input copy. Wine's uninstall registration records RootsMagic
version `12.1.2.0` and that same `C:\Program Files (x86)\RootsMagic 12\`
install location. The folder choice is unusual for a 64-bit program, but
does not by itself prove the installation is incorrect. No files were moved
or reinstalled; that could affect licensing and is unrelated to the
one-pixel rendering finding without more evidence.

The current launcher script uses `ROOT` and sets `PROJECT_DIR="$ROOT/ghidra-projects"`.
It reuses analyzed projects with `-process -noanalysis`; otherwise it
imports and analyzes the specified file. Example:

```bash
cd /home/rodney/Documents/ghidra-projects/rootsmagic12
./run_ghidra_decompile.sh '/path/to/sk4d.dll'
```

There was an earlier post-export error, `line 27: PROJECT_DIR: unbound
variable`, after a RootsMagic export had completed. The script currently on
disk defines `PROJECT_DIR`; that earlier error was from the previous script
state. If it recurs, inspect the active script version before rerunning
analysis.

RootsMagic auto-analysis took 2,911 seconds (about 48.5 minutes) and
succeeded; the export and project save also succeeded. The `pdfium.dll`
analysis took 261 seconds. Logs included expected missing-PDB warnings,
no-return name warnings, and some unreadable-byte/unresolved-constructor
decompilation warnings. The Java runtime was not by itself the explanation
for the long RootsMagic run: the giant executable's one-time analyzers,
including address-table creation and decompiler switch analysis, consumed
substantial time.

## Static decompilation findings already used

The following code path was identified in `RootsMagic_decompiled.c`:

1. `FUN_142001f00` sets up the Edit Person table columns (`Facts`, `Date`,
   `Details`) and sends each row's Details value to the grid's cell model
   through `FUN_1413afba0`.
2. `FUN_142001ba0` builds HTML-like Details strings, including
   `<div>&nbsp;</div>` and optional `<FONT color="#...">` markup.
3. `FUN_1413afba0` stores the text in the cell model and notifies the grid;
   that model setter does not itself paint the text.
4. `FUN_1408c73c0` wraps paragraph layout. `FUN_1408c73e0` wraps paragraph
   paint and calls the dynamically resolved Skia export.
5. The child paragraph paint thunk at `0x1408a1a07` adjusts the object
   pointer and jumps to `FUN_1408c73e0`.

The component string `tmsfmxcommentgridcellpopup` appears near grid/cell
construction in the executable decompilation. This is a lead for identifying
the FireMonkey grid component, not yet a proven class identification for the
specific one-pixel text object.

In `sk4d_decompiled.c`, `sk4d_paragraph_paint` is at guest address
`0x180010f00`, `sk4d_paragraph_layout` at `0x180010ef0`, and paragraph
metrics are stored at offsets read by the exports: height at `+0x238`,
maximum width at `+0x23c`, intrinsic widths at `+0x240`/`+0x244`, and longest
line at `+0x248`.

## Live GDB evidence

### Why the app was launched under GDB

Attaching GDB to an already running Tequila process failed:

```text
ptrace: Inappropriate ioctl for device
```

An attempt to set `kernel.yama.ptrace_scope=0` with sudo did not change the
setting; sudo required an interactive password. Hardware breakpoints were
also unavailable. To avoid source instrumentation, the installed RootsMagic
program was launched as a child of GDB. GDB confirmed the guest image bases
in Tequila's process:

```text
RootsMagic.exe  0x140000000
sk4d.dll        0x180000000
```

The debugger breakpoint on `0x180010f00` confirmed that Skia paragraph paint
is active. Most early hits were startup UI. A coordinate-filtered capture
then targeted the Details-column paragraph paints around x=70, y=5.

### The decisive clip call

A conditional breakpoint on `sk4d_canvas_clip_rect` at `0x180003380` stopped
on rectangles with height at most 1.1 px and width above 2 px. At the
relevant stop, the arguments were:

```text
rect = [2.0, 14.5, 224.0, 15.5]  # width 222, height 1
R8 = 1
R9 = 0
```

The stack showed the RootsMagic wrapper return at `0x1408ab4fc`, inside
`FUN_1408ab4e0`, with `FUN_140907170` as the text-control drawing routine.
The live object fields confirmed the source bounds:

```text
object +0x44  width  = 222.0
object +0x48  height = 1.0
object +0x4c  x      = 2.0
object +0x50  y      = 14.5
```

The decompiled routine constructs a rectangle from those fields with
`FUN_140026b50`, applies a clip rectangle through the canvas vtable, and
then loops over child text/paragraph objects and paints them. The child
paragraph had a normal 20 px height. This is direct evidence that the
paragraph draw is restricted to a 1 px strip before it reaches the canvas.

Metric samples from the paragraph paints reported 20 px height and widths
that fit the Details cell in most cases. Thus “paragraph never laid out” and
“paragraph has zero height” are not supported by this capture. The remaining
question is where the parent text control's `+0x48` becomes `1`.

### Temporary logs and script

Scratch artifacts from this live capture:

```text
/tmp/ghidra-paragraph-gdb.log
/tmp/ghidra-facts-metrics.log
/tmp/ghidra-cliprect.log
/tmp/ghidra-clip-bounds.log
/tmp/rm12-editperson-gdb.png
/tmp/rm12-gdb-window.png
/tmp/XrefReport.java
```

`XrefReport.java` was a temporary readonly Ghidra script for listing xrefs.
With `-readOnly -noanalysis`, xrefs to `FUN_140907170` showed calls from
`FUN_1409073f0` and `FUN_140909a10`. It also found references to the text
renderer vtable at `0x140900730`, including a constructor/initialization
path around `FUN_14090dff0`; the setter that supplies the one-pixel height
has not been located.

### Debugger exit and recovery

After the capture, GDB reported:

```text
X connection to :0 broken (explicit kill or server shutdown)
```

The debugger-launched app exited. No Tequila source or database file was
changed by this capture. RootsMagic was relaunched cleanly from the licensed
install without GDB. At handoff verification the visible window was
`RootsMagic 12 - ...pockenthal.rmtree`; one other older Tequila process was
also running but did not have a window listed. Neither process was killed.

## What went wrong before this capture

The larger investigation and earlier attempts are recorded in
`ROOTSMAGIC12_EDIT_PERSON_RENDERING.md`. In brief, Tequila has received
substantial graphics, DPI, D3D, DirectWrite, and trace work, but none is a
verified fix for this particular table. A Wine comparison showed that the
same broad API footprint exists on Windows, shifting attention from a
missing drawing entry point toward a wrong value in a layout/paint path.

One prior attempt added temporary `GetProcAddress` hooks for Skia exports.
They interfered with RootsMagic and the user reported that the application
was seriously broken. Those hooks were removed from `library.rs` and
`state.rs`, followed by a clean build. The current GDB capture added no
source hooks. Preserve all existing workspace changes; many files were
already modified before this handoff. This session added only this Markdown
file and the short pointer at the top of the existing investigation log.
Nothing was staged or committed, and no tests were run for this diagnostic.

## Next steps

1. Trace the assignment to the parent text control's height field at
   `+0x48`. Determine the constructor/layout path and inputs that produce
   `1.0`. Do not assume yet whether the value comes from RootsMagic's own
   layout or Tequila's behavior.
2. Capture a healthy text control through the same `FUN_140907170` path.
   Compare its width, height, origin, child paragraph metrics, clip rectangle,
   and caller. The right-side fact pane is a useful visible comparison.
3. If the bad height is produced by Tequila, make the narrowest correction
   at its source and verify the same Edit Person Facts grid visually. Avoid
   forcing the clip rectangle as a workaround until its origin is known.

At the last check the clean RootsMagic window was open. The Tequila source
tree was not changed by this session; it remains an investigation, not a
completed fix.
