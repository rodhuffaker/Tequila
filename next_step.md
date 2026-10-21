# Next step: three real bugs found live-using RootsMagic 12 on the
# user's actual desktop — a DPI mismatch, a D3D9 resource leak, and an
# input-routing bug that isn't fully understood yet

This session moved from headless probing (see `last_completed_step.md`'s
account of the database-open qualification) to actually launching
RootsMagic 12 as a real, visible window on the user's desktop and using
it interactively. That surfaced three real, reproducible bugs that
headless probing never would have — qualification work from here should
default to live-desktop use for anything involving dialogs, click
targets, or visual layout, not just headless `--click` probes.

## How to launch it for real, interactive use

The user has a real registered RootsMagic 12 install, outside this repo,
in their normal Wine prefix — **use this copy**, not a scratch directory,
for anything involving file browsing or real data:

```
cargo build -p tequila-cli --release
DISPLAY=:0 ./target/release/tequila run --display linux \
  "/home/rodney/.wine/drive_c/Program Files (x86)/RootsMagic 12/RootsMagic.exe"
```

`default_c_drive` (`crates/tequila-cli/src/run.rs`) auto-detects the
`drive_c` ancestor and maps the whole Wine prefix as `C:`, and
`~/.wine/drive_c/users/rodney/Documents` is a real symlink to
`/home/rodney/Documents` — so the real Open File dialog (Zenity; see
`tests/applications/README.md`) can browse to and open any of the user's
real `.rmtree` files, and the app launches already registered (real
`RootsMagicApp.xml`) with a real Recent Trees list. Launch it
backgrounded (`nohup ... &`, `disown`) so the session can keep working
while it runs, and check `ps aux | grep "[t]equila run"` for its PID
before killing/relaunching — the actual process is the second line (not
the `nohup`-wrapping subshell `bash -c` PID).

`DISPLAY=:0` in this environment is the user's own real, live desktop
(confirmed via `wmctrl -l` showing their actual browser windows) — not an
isolated test display. Computer-use tools were not available this
session to see it directly; diagnosis relied entirely on the user's own
descriptions plus Tequila's own logging/tracing. If computer-use tools
become available in a future session, request access and use them to see
the actual screen rather than guessing from text descriptions alone.

## Bug 1: font/UI too small — real cause confirmed, not fixed

The user's real display: `Xft.dpi: 192` (3840×2400, genuine 2x HiDPI;
`xrdb -query` / `xdpyinfo`). Tequila hardcodes `GetDeviceCaps`'s
`LOGPIXELSX`/`LOGPIXELSY` to 96 unconditionally
(`crates/tequila-runtime/src/behaviors/text.rs:1130`), regardless of the
host display. This is not a one-line fix: reporting a different DPI to
the guest without also scaling Tequila's own rendering pipeline (window
sizing in `tequila-window`, GDI/text layout, the D3D9 viewport math) to
match would make things worse, not better (FireMonkey would compute
layout for a bigger logical canvas than Tequila actually renders into).
Real DPI awareness end-to-end is a real feature, not a quick patch — not
attempted this session; the user explicitly chose to scope it out
separately rather than start it ad hoc.

## Bug 2: double-click sometimes opens the wrong thing (fixed partially, not root-caused)

Double-clicking a person box in the pedigree tree sometimes opened the
command-palette/search feature instead of Edit Person. Found and fixed
one real contributing cause: `tequila-window/src/input.rs`'s
`double_click()` required the two clicks land within a hardcoded
**4-pixel** radius (real Windows' 96-DPI default, applied unconditionally
regardless of the host's real DPI) — on a screen where everything renders
much smaller than it should (see bug 1), hitting the same 4 physical
pixels twice is a much stricter target than normal hand precision allows.
Widened to 16px (commit `a5320c0`).

**This did not fully fix it — confirmed live, after the fix, the same
misfire still happened intermittently** (sometimes the double-click
registers and reaches real Direct3D device/resource creation — see bug 3
— sometimes it still opens the command palette). This inconsistency
doesn't fit a pure pixel-tolerance explanation well; a more likely
unified cause is a coordinate-mapping issue between where the user visually
clicks and the guest-relative coordinates Tequila delivers (plausibly tied
to the same DPI mismatch as bug 1 — an offset or scale error in click
coordinates, not just the tolerance radius). Not root-caused.

**Next step here**: add coordinate-logging diagnostics (temporary
`eprintln!`, like the ones used and reverted for bug 3 below) at the
point `DisplayEvent::PointerButton`/`PointerMoved` coordinates enter
`crates/tequila-runtime/src/behaviors/input.rs` (`post_mouse`/the
`PointerButton` arm around line 403), to compare the coordinates Tequila
actually delivers against what the user reports clicking on. Also worth
checking: whether FireMonkey's tree view relies on the real
`WM_LBUTTONDBLCLK`/`CS_DBLCLKS` mechanism at all for this control, or
implements its own click-timing internally (in which case the fix in
this file wouldn't apply to this control regardless of tolerance).

## Bug 3: "cannot create Direct3D device" — root cause confirmed, not fixed

Reproduced live. Root cause, confirmed by reading the code (not yet
fix-verified against a live repro — see below): **every D3D9 resource
Tequila creates is leaked for the life of the process.**
`crates/tequila-runtime/src/behaviors/graphics.rs`'s `d3d9_resource_method`
handles `AddRef`/`Release` (vtable slots 1 and 2) as `call.set_return_u64(1)`
and nothing else — no refcount, no removal from `state.d3d9_resources`, no
`state.space.release()` of the backing reservation
`d3d9_create_resource` made. The D3D9 *device* itself is cached once and
reused (`d3d9_device`'s `if let Some(device) = *stored { return Some(device) }`),
so that part is fine; it is textures, surfaces, vertex/index buffers, and
vertex declarations created over a long real session (every redraw,
every dialog opened) that pile up forever. Eventually
`state.space.reserve(...)` inside `d3d9_create_resource` starts failing
(out of address space to hand out), the resource creation returns `None`,
and the generic failure path in `d3d9_device_method` returns
`0x8007_000e` (E_OUTOFMEMORY) for whatever resource-creation call that
was — which FireMonkey surfaces to the user as a Direct3D error. This
also explains why it's intermittent and gets *more* likely the longer a
session runs, and why the user saw it multiple times in a row (nothing
freed between attempts).

Diagnostic `eprintln!`s were added and confirmed this is plausible
(`d3d9_create_resource`'s `reserve` failure logged with the live resource
count from `state.d3d9_resources`), then reverted before committing
anything, per this project's usual practice — not kept in the tree. To
redo this diagnostic quickly: log `state.d3d9_resources.lock().len()`
wherever `d3d9_create_resource`'s `state.space.reserve(...)` call returns
`Err`.

**The real fix**: implement real COM reference counting for D3D9
resources — track a refcount per resource (not just insert-and-forget in
`state.d3d9_resources`), and on `Release` reaching zero, remove it from
`state.d3d9_resources` and call `state.space.release(base)` on its
backing reservation (the same pattern `MappedRegion`'s `Drop` and
`VirtualSpace::release` already use elsewhere). Do the same for the
device's own per-process entries if they turn out not to be reused
correctly across multiple `CreateDevice` calls — not fully audited this
session, since the *device* was confirmed cached/reused correctly, but
worth a second look once resource lifetime is fixed, in case a second
top-level window (if RootsMagic's Edit Person dialog turns out to be a
genuinely separate Direct3D-owning window, not sharing the main window's)
needs its own real device rather than silently reusing the first one's.

---

Two performance directions are still open from the previous session (not
pursued further this session, since the user chose to qualify with real
live use instead): critical-section emulation contention
(`crates/tequila-runtime/src/behaviors/critsec.rs`) is still the next
performance lever if resumed, and the two pre-existing, unrelated test
failures (`tequila-runtime`'s `a_guest_using_files_directories_and_devices_passes_its_own_checks`
and `lines_rectangles_pixels_and_text_land_where_windows_puts_them`, and
`tequila-window`'s `invalidating_a_parent_reaches_its_children_unless_it_clips_them`)
remain exactly as documented before, reconfirmed via `git stash`
comparison multiple times this session — not investigated, not this
session's regressions.

---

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
