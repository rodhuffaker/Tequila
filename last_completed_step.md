# Last completed step: real DPI awareness and the D3D9 leak fixed and shipped; the click-routing bug proven to be inside RootsMagic.exe, not Tequila

Continuing the same live-desktop RootsMagic 12 session as the entry
below ("three real bugs found"), across two commits this session fixed
two of those three bugs for real, and made decisive, if not yet
complete, progress on the third. See `next_step.md` for the full current
state and concrete next steps; this entry is the narrative of how this
session got there.

## Shipping real DPI awareness (commit `176877f`, then `5e1318f`)

The previous session had explicitly scoped out "Bug 1" (font/UI
rendering much smaller than real Wine on the user's HiDPI screen) as "a
real feature, not a quick patch." This session implemented it: added
`DisplayHost::dpi()` (default 96 so headless/tests are unaffected),
made `tequila-display-linux` report the desktop's real DPI and delete
its own "TQ53" bitmap-doubling entirely (surfaces are now created at
exactly the requested size and presented pixel-for-pixel), and made
`GetDeviceCaps`, `SPI_GETNONCLIENTMETRICS`, `GetDpiForMonitor`, and
Direct2D's `GetDesktopDpi` all report that real value. Verified via a
live screenshot comparison against real Wine rendering the identical
screen (`Jose_Luis.rmtree`'s pedigree view) — captured with
`import -window <id>` and pixel-measured with ImageMagick/Python — and a
full `cargo test --workspace` run confirmed byte-identical to the
pre-existing failure baseline via `git stash` comparison. Committed as
`176877f`.

Live testing immediately showed this wasn't enough on its own — text
still looked small. Root cause: Direct2D render targets draw in DIPs,
scaled to device pixels by the target's own DPI (`SetDpi`, defaulting to
the desktop DPI) — and that scaling was a complete no-op in Tequila:
`SetDpi` did nothing, and every DIP-consuming draw call (`FillRectangle`,
`DrawText`, `DrawTextLayout`, `DrawGlyphRun`) treated DIP coordinates as
device pixels directly. Added real per-render-target DPI tracking
(`ProcessState::graphics_target_dpi`, a `HashMap<usize, f32>` keyed by
the target's guest address, defaulting to the host's real DPI) and
scaled every DIP value in that whole draw path. Confirmed by a direct
pixel test: before this fix, a captured "Home" title's adjacent pixel
pairs matched 100% (proof of literal nearest-neighbor doubling); after,
~91% (ordinary anti-aliased continuity, not simulated blocking) — the
rendering genuinely switched from a blown-up bitmap to native-resolution
glyph rasterization. While in the area, also implemented real D3D9 COM
reference counting (`D3d9Resource::refcount`, real `AddRef`/`Release`
freeing the backing reservation at zero), fixing the previous session's
root-caused-but-unfixed "cannot create Direct3D device/surface" crash
(former "Bug 3"). Both committed together as `5e1318f` (same test-suite
verification as above).

## The click-routing bug: ruled out Tequila, found it's inside RootsMagic.exe

The user kept testing live between fixes and reported the pedigree
view's double-click (and right-click) misfire — opening a
search/"command palette" window instead of Edit Person or a context menu
— with wildly inconsistent apparent severity across different test runs:
"works for the root person only," then "most everything," then "only
one opened person editor" even on a build with *none* of this session's
changes. That last result came from a deliberate controlled test:
checked out the exact pre-session commit (`27a7098`), built it, and had
the user test that specific binary — it misfired too, conclusively
proving this bug predates the session and isn't something the DPI/D3D9
work caused or worsened (the earlier "almost everything fails" readings
were most likely just normal session-to-session variance in a
genuinely-inconsistent pre-existing bug, not a true regression; see
`next_step.md` for why the "exhaustion from the D3D9 leak" hypothesis
that briefly looked promising didn't hold up either).

Needed a much more direct diagnostic than trace archaeology to make
progress. Added a temporary `eprintln!` right in
`crates/tequila-runtime/src/behaviors/input.rs`'s `PointerButton`
handling, logging each click's point, the `window_at()`-resolved target
`hwnd` and its rect, `CS_DBLCLKS`, tolerance, and whether
`double_click()` fired — then had the user click around normally with
that build. Result, across ~30 clicks: **Tequila detected and delivered
every double-click correctly, with accurate coordinates, every single
time** — no misses, no wrong targets. The pedigree tree turned out to
have no per-person child `HWND`s at all (every click on it resolves to
the single top-level window, `0x10024`); only the detail panel's small
controls (scrollbars, presumably) are real child windows. This is
strong, direct proof that Tequila's input-dispatch layer is not the
source of this bug — the decision "which person is at this point" is
made entirely by RootsMagic's own FireMonkey canvas code, using
whatever client-size/DPI/layout state it reads through other APIs. The
diagnostic was reverted before committing (confirmed clean via `git
diff`/`git status` showing no changes), consistent with this project's
practice of not keeping ad hoc instrumentation in the tree.

## A second, related finding: Edit Person sometimes crashes

Discovered incidentally while testing the click bug. Confirmed via a
`--trace` run's `EXCEPTION.FAULT.DETAIL` events and live screenshots of
RootsMagic's own "Access violation..." error dialog (legible once
captured and viewed at native resolution — the dialog itself is just
small, 420×104 physical pixels, which is what made it unreadable on the
user's real HiDPI panel). Disassembled the exact faulting instruction in
the real `RootsMagic.exe` with `objdump -d ... -M intel`: it's Delphi's
compiler-generated "clear this interface field" helper, crashing while
trying to read the vtable of an interface pointer it's about to
`Release()` — one observed instance held the literal value `0x38` (not a
real pointer at all), another a stale-looking heap address matching the
`base + 0x100`-style object-pointer pattern Tequila's own COM/D3D9/D2D
object allocation uses. The call chain runs through one of Tequila's own
generated DirectWrite trampolines, so the leading hypothesis is a bad
interface pointer Tequila itself handed back, not a RootsMagic-internal
bug — see `next_step.md` for the precise next diagnostic (an isolated
single open-and-crash trace, since the broader traces this session were
too noisy to pin down which specific API call stores the bad pointer).

## Session housekeeping

Two large (3.3–9.5 GB) `--trace-file` outputs and one 67.7 MB copy of
the real `RootsMagic.exe` made for `objdump` were created and deleted
from `/tmp` during this session (not project files, not committed) —
`/tmp` had 86–95 GB free throughout, never a real constraint, but worth
remembering that `--trace-file` streams the *entire* session (not just a
bounded recent window the way the ring-buffer `freeze_to_writer` stderr
dump at process exit does) and grows fast under heavy D3D9/input
activity, so bound `--timeout-ms` deliberately and delete promptly when
done with a trace.

---

## Previous completed step: live-desktop use found three real bugs; one fixed (partially), two root-caused but not yet fixed

Continuing the same session as the entry below (database-open
qualification), the user asked to actually launch RootsMagic 12 as a
real, visible window and use it — a shift from headless `--click`
probing to live interactive use, which immediately surfaced real bugs
headless probing never would have.

## Launching for real use: the user's actual Wine-installed copy, not the scratch directory

The scratch `/tmp/tequila-rootsmagic/app/RootsMagic.exe` this session's
headless probing built up (see the entry below) has no real file access
beyond what was manually copied in. The user has a real, already-
registered RootsMagic 12 install in their normal Wine prefix:
`~/.wine/drive_c/Program Files (x86)/RootsMagic 12/RootsMagic.exe`, with
`~/.wine/drive_c/users/rodney/Documents` a real symlink to
`/home/rodney/Documents`. Launching *that* executable instead (`tequila
run --display linux "/home/rodney/.wine/drive_c/Program Files
(x86)/RootsMagic 12/RootsMagic.exe"`) gets `default_c_drive`'s existing
drive_c auto-detection to map the whole prefix as `C:`, so the real Open
File dialog can browse to and open any of the user's real `.rmtree`
files, and the app launches pre-registered with its real Recent Trees
list — confirmed working: the user opened their real, substantial
`Genealogy/jose_luis/Jose_Luis.rmtree` (tens of megabytes, unlike the
near-empty `huffaker.rmtree` test file the earlier headless work used)
and it rendered correctly.

`DISPLAY=:0` in this environment turned out to be the user's own real,
live desktop (`wmctrl -l` showed their actual browser windows, including
this very conversation) — not an isolated test display. Computer-use
tools (`mcp__computer-use__*`/`mcp__remote-devices__computer_*`) were
checked via `ToolSearch` and were not available this session, so
diagnosis relied entirely on the user's own text descriptions of what
they saw plus Tequila's own logging/tracing, never on directly viewing
the screen. If computer-use tools are available in a future session, use
them for this kind of qualification work instead of relying on
descriptions.

## Three real bugs found; see next_step.md for full detail on each

1. **Font/UI too small**: the user's real display is genuinely HiDPI
   (`Xft.dpi: 192`, 3840×2400) but Tequila hardcodes `GetDeviceCaps`'s
   `LOGPIXELSX`/`LOGPIXELSY` to 96 unconditionally
   (`crates/tequila-runtime/src/behaviors/text.rs:1130`). Root cause
   confirmed; not fixed (a real DPI-awareness feature across window
   sizing/GDI/D3D9, not a quick patch — the user explicitly scoped this
   out of this session).

2. **Double-click sometimes opens the command palette instead of Edit
   Person**: traced to `tequila-window/src/input.rs`'s `double_click()`
   using a hardcoded 4-pixel tolerance (correct for real Windows at 96
   DPI, far too strict given bug 1's effective on-screen scale). Widened
   to 16px (commit `a5320c0`) — but **confirmed live, after the fix, the
   misfire still happens intermittently**, which doesn't fit a pure
   pixel-tolerance explanation cleanly. Not fully root-caused; next_step.md
   has the specific next diagnostic (log actual delivered coordinates
   against what the user reports clicking).

3. **"cannot create Direct3D device"**: reproduced live (the user saw it
   "3 times" in a row). Root cause found by reading
   `crates/tequila-runtime/src/behaviors/graphics.rs`: every D3D9
   resource (texture, surface, vertex/index buffer, vertex declaration)
   Tequila creates is leaked for the process's entire life —
   `d3d9_resource_method`'s `AddRef`/`Release` (vtable slots 1/2) are
   `call.set_return_u64(1)` and nothing else, never decrementing a
   refcount, never removing the resource from `state.d3d9_resources`,
   never releasing its `VirtualSpace` reservation. Over a long real
   session, `state.space.reserve(...)` inside `d3d9_create_resource`
   eventually starts failing (out of address space), which the generic
   failure path in `d3d9_device_method` reports as `E_OUTOFMEMORY` —
   FireMonkey's own Direct3D error dialog. Confirmed plausible via
   temporary diagnostic `eprintln!`s (logging `state.d3d9_resources`'s
   live count at the `reserve` failure point), then **reverted before
   committing anything** — not a repro-verified fix yet, just a
   well-evidenced root cause. The D3D9 *device* itself was checked and
   is correctly cached/reused across `CreateDevice` calls, so that part
   is not the leak.

Debugging this lived entirely through repeated live restarts
(`kill`/relaunch, `ps aux | grep "[t]equila run"` to find the real PID
versus the `nohup`-wrapping subshell's), since the lightweight D3D9
`eprintln!` logging (`D3D9-DEVICE method=...`) is deduplicated per
vtable slot for the process's lifetime — a slot already logged once by
the main window stays silent for every later call, including whatever a
newly opened dialog does, and the `d3d9_entry`-based `IDirect3D9`-level
calls (`CreateDevice`, `CheckDeviceType`, `CheckDeviceFormat`,
`GetAdapterDisplayMode`) bypass the `--trace` `FlightRecorder`/`Registry`
mechanism entirely — they are raw `ImportEntry` stubs with no named
behavior event at all, so even a full `--trace` run captures nothing
about them without deliberately added logging. This is worth knowing
before the next live debugging session: plan to add targeted `eprintln!`s
up front for anything in the D3D9 `d3d9_entry`-based factory methods,
rather than expecting `--trace` alone to show them.

## Previous completed step: database open now qualifies all the way to the real family tree view; two of three performance layers fixed

Before this session, commit `b165f37` ("Fix RootsMagic rendering and
input handling") closed out the `CreateGlyphRunAnalysis` work this file
used to describe as outstanding below — `IDWriteFactory::
CreateGlyphRunAnalysis` (`write_factory` vtable slot 23 in
`crates/tequila-runtime/src/behaviors/graphics.rs`) is now a real
implementation with working `GetAlphaTextureBounds`/`CreateAlphaTexture`,
confirmed by the `DWRITE-CreateGlyphRunAnalysis`/`DWRITE-
GetAlphaTextureBounds` trace lines it emits. RootsMagic 12's welcome
screen genuinely renders: teal header, both version-option rows, icons,
all legible (`pnmtopng`'d and visually checked, not just exit code). That
commit is not written up in this file; this entry folds it in as
confirmed-true background rather than redoing it.

This session's user-facing starting point: "RootsMagic is almost
working... it needs to be fixed more and optimized... Maybe tequila is
just slow," later sharpened to "the database loads really slow, that's
not normal." Both turned out to be real, investigable claims, not vague
impressions — see below.

## Getting past the welcome screen without touching the live desktop

`crates/tequila-cli/src/run.rs` gained a `--click X,Y` flag (repeatable;
commit `5340b2d`): 3 seconds after startup (or after the previous click),
it injects a left click via `HeadlessDisplay::inject` — the same
mechanism `tests.rs`'s existing headless probes already use to script
keys, just coarser (a fixed delay instead of waiting on a window title,
for screens with no title worth polling). This matters because the
session's X display (`DISPLAY=:0`) turned out to be the user's own real,
live desktop (`wmctrl -l` showed this very conversation's browser tab
among the windows) — `xdotool`-driving that would have been genuinely
disruptive, so everything here stayed headless/off-desktop throughout,
consistent with this project's own prior practice (see the "Isolated
native-picker qualification" section of `tests/applications/README.md`:
"not the user's desktop").

## Getting RootsMagic registered and pointed at a real database

The user has a real registered RootsMagic 12 install, outside this repo,
in their normal Wine prefix: `~/.wine/drive_c/ProgramData/RootsMagic/
Version 12/RootsMagicApp.xml` holds the real (encrypted-at-rest)
`Name`/`Key` registration pair, and `~/.wine/drive_c/users/rodney/
AppData/Roaming/RootsMagic/Version 12/RootsMagicUser.xml` holds a
`RecentFiles` list including the user's own
`C:\users\rodney\Documents\RootsMagic from Windows\Other Windows
files\Users\rhuffaker-admin\Documents\huffaker.rmtree`.

Tequila resolves `CSIDL_COMMON_APPDATA` (0x23) to `C:\ProgramData` and
falls back to `C:\users\<name>\AppData\{Roaming,Local}` for
`APPDATA`/`LOCALAPPDATA` when no environment variable is set (see
`get_folder` in `crates/tequila-runtime/src/behaviors/shell.rs`), and the
default `C:` drive is the executable's own directory (no `--drive`
needed). So copying that same file layout into
`/tmp/tequila-rootsmagic/app/` makes the guest see itself as already
registered, with a real Recent Trees entry:

```
APP=/tmp/tequila-rootsmagic/app
mkdir -p "$APP/ProgramData/RootsMagic/Version 12"
cp ~/.wine/drive_c/ProgramData/RootsMagic/"Version 12"/RootsMagicApp.xml \
   "$APP/ProgramData/RootsMagic/Version 12/RootsMagicApp.xml"
mkdir -p "$APP/users/rodney/AppData/Roaming/RootsMagic/Version 12"
mkdir -p "$APP/users/rodney/Documents/RootsMagic from Windows/Other Windows files/Users/rhuffaker-admin/Documents"
cp ~/Documents/huffaker.rmtree \
   "$APP/users/rodney/Documents/RootsMagic from Windows/Other Windows files/Users/rhuffaker-admin/Documents/huffaker.rmtree"
# RootsMagicUser.xml: same shape as the real one, RecentFiles pointing at
# the path just created above (see git history of this file, or the real
# one in the Wine prefix, for the exact XML).
```

With that in place: `--click 150,108` (the "RootsMagic 12 - Full
Registered Version" row) skips straight past the "Unlock RootsMagic"
registration screen into Home, which shows a real "Recent Trees" card —
`huffaker.rmtree`, `Version: 12 • Rodney Huffaker • People`, read
straight out of the real SQLite file. `--click 240,155` (that card's row)
opens it.

`huffaker.rmtree` itself (confirmed via `sqlite3 huffaker.rmtree
.tables`/`select count(*) from ...`) is a near-empty test/demo file: 1
`PersonTable` row, 0 `EventTable`/`FamilyTable`/`CitationTable`/
`SourceTable` rows, 240 `PlaceTable` rows (a standard reference place
list, not user data) — this matters for interpreting every call-count
number below: a real, populated tree would be worse, not better.

## Three performance layers found; two fixed, one found but untouched

**Layer 1: FireMonkey's style system (fixed, small win).** Tracing the
welcome screen alone (before any database involvement) showed ~389,000
events in ~2 seconds, 58% of them `LCMapStringW` (`TEXT.LOCALE.MAP`):
225,585 calls, 1,337 distinct strings, dominated by FireMonkey style-
object names (`"background"` ×23,826, `"glyphstyle"` ×15,077, `"text"`
×14,268, plus scrollbar/switch/filter names like `GaussianBlur`,
`Switch-style`) — the default UI style sheet being parsed and registered
once at startup, each named sub-object looked up case-insensitively.
Commit `cef7963` added an ASCII fast path to `locale_map_wide` (in
`crates/tequila-runtime/src/behaviors/version.rs`) and the matching
`case_buffer`: ASCII casing never changes the UTF-16 unit count (unlike
full Unicode casing), so it can map in place instead of round-tripping
through `String::to_lowercase`/`to_uppercase`'s Unicode case tables.
Measured effect: handler-only time for those 225,585 calls dropped from
505.96ms to 479.55ms (~5%) — confirming, not just assuming, that most of
the cost was never in Tequila's handler body but in the guest-side
FireMonkey/style-engine code calling it so often. This is a one-time
startup cost (not per-frame), and would also cost real (if much smaller)
time on actual Windows — FireMonkey's style loading is independently
known to be slow in general.

**Layer 2: `process_vm_readv`/`writev` per guest memory access (fixed,
real win).** `strace -f -c` against the database-open probe showed
`getpid` (886,306 calls) and `process_vm_readv`/`process_vm_writev`
(~267,000 + ~227,000) consuming ~19% of total syscall time. Mechanism:
Tequila runs guest x86-64 code *natively* — there is no instruction
emulator — and every import handler's guest memory read/write
(`crates/tequila-host-linux/src/lib.rs`'s `LinuxHost::read`/`write`)
deliberately goes through `process_vm_readv`/`writev` on Tequila's own
PID instead of a plain pointer copy, specifically so an invalid guest
pointer reports `EFAULT` instead of crashing the host with `SIGSEGV` (a
real, load-bearing safety property — see the `CreateGlyphRunAnalysis`
dead end below for a concrete prior incident where skipping an
equivalent safety net caused a real uncaught host segfault). But it means
every string-argument read and every result write pays a full kernel
round-trip, and this database-open probe alone drives ~500,000 of them.

Fix (commit `dd3ab6f`): `tequila-memory`'s `VirtualSpace` (already
tracking every heap/`VirtualAlloc`'d range's committed bounds and
protection, for `VirtualProtect`/`VirtualQuery` emulation) gained
`try_read`/`try_write`: a direct `copy_nonoverlapping` with no syscall
for any range the space's own bookkeeping can vouch for, checked and
copied under the same lock `commit`/`decommit`/`protect`/`release` hold
across their own host-level syscalls (no TOCTOU race with a concurrent
change to the range), falling through to the existing always-safe
syscall path for anything it can't vouch for — notably the main PE
image, which `MappedImage`/`protect_image_pages` own instead (see
`memory.rs:432`'s comment; this fast path does **not** cover image-
section reads, a deliberately smaller, lower-risk v1 scope the user
picked over also integrating `tequila-loader`). A new `FastMemory`
adapter (`tequila-memory/src/fast.rs`) wraps a `HostMemory` + its
`VirtualSpace` as a drop-in `HostMemory`, used at `guest::read_wide`'s
two hottest callers (`locale_map_wide`, `case_pointer`); `window.rs`'s
`read_bytes` and a new `write_bytes` got the same fast path inline,
since they already have `state.space` in scope, and cover
`locale_map_wide`/`case_buffer`'s traffic directly.

**First version used a plain `Mutex` and made things worse, not
better — a lesson worth re-learning before adding any more locking
here.** `try_read`/`try_write` only ever *read* `VirtualSpace`'s
bookkeeping (the guest-memory copy itself is a raw pointer access
elsewhere, not a mutation of the tracked `BTreeMap`), but the first
implementation locked it with the same `Mutex` `commit`/`decommit`/
`protect`/`release` use. Under RootsMagic's several guest threads doing
memory-heavy work, that serialized the now-very-frequent fast-path
readers against each other badly enough that `futex` became 74% of
total syscall time (`strace`) — worse than the `process_vm_*` syscalls
just removed, even though those dropped as measured. Switching
`VirtualSpace`'s lock from `Mutex` to `RwLock` (readers use `.read()`,
the four writers use `.write()`) fixed it: `process_vm_readv` dropped
from ~267,000 to ~86,000 and `process_vm_writev` from ~227,000 to
~34,000 for the same probe, with both versions passing the same tests
(`cargo test -p tequila-memory`: 27 passed, including new tests covering
the safety-critical cases — uncommitted memory, wrong protection, a
range straddling committed/uncommitted, an address not reserved through
`VirtualSpace` at all, address-arithmetic overflow; `cargo test -p
tequila-runtime --lib`: the same 2 pre-existing failures as every
baseline this session, confirmed unrelated via `git stash` comparison
both times).

**Layer 3: critical-section emulation (found, not fixed).** With layer 2
fixed, overall wall-clock for the database-open probe did not visibly
improve — `strace -f -c` afterward showed `futex` at 76% of total syscall
time (109,484 calls), up from negligible before either memory fix. Not
yet root-caused with the same rigor as layers 1 and 2; see `next_step.md`
for the specific hypothesis (`crates/tequila-runtime/src/behaviors/
critsec.rs`'s `get_or_create` taking a plain `Mutex<HashMap<...>>` lock on
every `EnterCriticalSection`/`LeaveCriticalSection` call, with
FireMonkey's own allocator apparently wrapping very frequent operations
in critical sections) and how to confirm it before assuming the fix
looks like layer 2's.

## The actual qualification result: the real family tree view renders

With the above in place, `--click 150,108 --click 240,155` against
`/tmp/tequila-rootsmagic/app/RootsMagic.exe` (headless, `--dump-frame`)
goes all the way from the welcome screen through registration-skip,
Home, and a real database open into RootsMagic's actual family-tree
editor: title bar reads `huffaker`, full sidebar nav (Home/File/Places/
Sources/Media/Tasks/Addresses/Search/Publish), a pedigree chart with
ancestor-slot boxes and "+" add-parent buttons, and a person panel
correctly showing "Rodney Huffaker" with Spouses (0)/Parents (0) and a
search index listing "Huffaker, Rodney" — all rendered through
RootsMagic's D3D9 backend. Confirmed visually (`pnmtopng` + image read),
not just by exit code.

This is not fast: a `--timeout-ms 20000` probe's trace showed the new
window's `DISPLAY.SURFACE.CREATE` not happening until essentially the end
of that 20-second window, while a separate `--timeout-ms 150000` probe
captured the fully-rendered tree view at its 150-second timeout, by then
settled into a normal idle pattern (periodic small `FILE.READ`s on the
database — SQLite-style header/change-counter re-checks — alternating
with steady D3D9 redraw activity, the same pattern a genuinely idle,
correctly-functioning window shows, not a stuck one). So: somewhere
between roughly 20 and 150 seconds from click to fully open, on a
database with essentially no real data in it. Real file I/O is not the
bottleneck — the whole trace of a 20-second probe had only 30 total
`FILE.READ` events, 21 of them against the database.

This is a genuinely large qualification jump from "one startup screen's
text renders" (this file's previous framing) to "a real database opens
and the actual family-tree UI works" — `next_step.md` lays out both
remaining directions (continue chasing layer 3's speed, or qualify
further into the now-working tree view) without picking one, since the
user has been deciding each step of this rather than letting direction
be assumed.

## Reproducing the RootsMagic repro state

The guest profile this session built lives entirely outside the repo, in
`/tmp/tequila-rootsmagic/app/` (not version controlled, and `/tmp` is not
durable across reboots) — see "Getting RootsMagic registered and pointed
at a real database" above to rebuild it if it's gone. The underlying
`RootsMagic.exe` and the user's own `huffaker.rmtree` are themselves
outside the repo too (`~/Documents/huffaker.rmtree`,
`/tmp/tequila-rootsmagic/app/RootsMagic.exe`).

## Previous completed step: bisected to CreateGlyphRunAnalysis as the real blocker

Bisected the previous step's "fuller font chain" diagnostic to find exactly
which piece avoids the Scene-nil crash (none of the earlier framing —
"CreateFontFace", "a more complete font" — pinned it down precisely
enough). Each combination was tested with `--dump-frame`, not just exit
code/stderr: the Scene crash shows up as a normal-looking
`execution timed out` exit with a live crash-dialog window still open, so
exit code alone is not evidence of success (a mistake made once this step,
caught by checking the actual frame).

Confirmed by elimination:
- `font_collection_vtable[3] = get_one` + `FindFamilyName` reporting
  "found" + a working `CreateFontFace` alone: **still the Scene-nil
  crash.**
- + real `GetWeight`/`GetStretch`/`GetStyle`/`GetSimulations` constants:
  **still the Scene-nil crash.**
- + `IDWriteFontFace::TryGetFontTable` answered at all (even an honest
  "doesn't exist", no real table data): **Scene-nil crash goes away**,
  replaced by the Tequila-side `0x1808fdea9` crash from two steps ago,
   reproduced byte-for-byte identically. `TryGetFontTable` being answered
  (not left silently returning success with nothing written, `logged_no_op`'s
  default) is the deciding factor — not which answer it gives.

With that isolated, looked up what `write_factory[23]` (the slot that was
about to be called right before the Tequila-side crash, per the trace tail
in both reproductions) is in the real `IDWriteFactory` vtable layout:
**`CreateGlyphRunAnalysis`** — the actual DirectWrite glyph-rasterization
entry point. It is currently `logged_no_op`, which "succeeds" (`S_OK`)
without writing its output `IDWriteGlyphRunAnalysis**` — so the caller
gets an uninitialized/garbage pointer back as a "successful" result and
presumably calls a method through it next, a very plausible source of a
write to a near-null address.

This is the mechanism commit `6e8da69` called "unidentified" ("the
mechanism Skia4Delphi uses to get glyph shapes for the canvas hasn't been
identified yet"). It is now identified: `IDWriteFactory::
CreateGlyphRunAnalysis`.

**Tried the obvious fix and it made things worse, not better — recorded as
a confirmed dead end, do not repeat it.** Returning an honest failure
(`E_NOTIMPL`) from slot 23, the same pattern that fixed `AddMapping`,
changed the call sequence (new slots 21 and 24 appeared, never seen
before) and led to a **real, uncaught host-process segfault** (`timeout:
the monitored command dumped core`), not even routed through Tequila's own
guest-SEH "unhandled exception" reporting the way every crash so far has
been. `AddMapping`'s "just fail it" fix worked because FireMonkey was
retrying a no-progress loop; `CreateGlyphRunAnalysis` failing instead sends
the caller down a different, even-less-tested path. This needs a real
implementation (an actual `IDWriteGlyphRunAnalysis` stand-in with working
`GetAlphaTextureBounds`/`CreateAlphaTexture`, not a bare success or
failure), not another guess at a return code.

All diagnostic changes reverted again (`git checkout`); clean baseline
reconfirmed (`cargo build -p tequila-cli`, a crash-free run, and `cargo
test -p tequila-runtime --lib` showing the same single pre-existing
failure as every prior baseline check this session).

## Previous completed step: a fuller font chain gets past Scene-nil, into a new Tequila-side crash

Found `/home/rodney/rootsmagic-wine-test/` on this machine (not part of this
repo): an extensive, independent prior investigation into running
RootsMagic **11** (32-bit) under Wine, with its own patched
`dwrite`/`d2d1`/`dxgi` builds, dozens of markdown write-ups, and git history
under `wine-wine-11.17/`. Worth reading before touching DirectWrite/Direct2D
in Tequila again — see `WINE-UPSTREAM-REPORT.md` and
`EXECUTABLE-INSPECTION.md` in that directory. Load-bearing facts extracted
from it:

- RootsMagic's FireMonkey build embeds `FMX.Canvas.D2D`/`TTextLayoutD2D`
  (Direct2D is the real canvas/text backend, confirmed by class names in
  the binary itself), `FMX.Canvas.GDIP`, `FMX.Canvas.GPU`,
  `FMX.Context.DX9`, and `FMX.Context.DX11` all linked in — FireMonkey picks
  one backend from several at runtime, and nothing here proves which one
  RM12 settles on without checking.
- Even with Wine's **real** `dwrite`/`d2d1` (not stubs) and a long series of
  targeted patches (`IDWriteTextLayout::HitTestTextRange`, Direct2D
  `PushLayer`/`PopLayer` clip-stack, geometry buffer pooling, shader
  caching, a custom per-window GDI-cached-frame presentation shim),
  RootsMagic 11 under Wine never reached a fully-confirmed-working state —
  the family tree view stayed incomplete and the project's own status docs
  explicitly say "must not be called working" as late as 2026-09-14. A
  `rootsmagic-working-20260925.tar.gz` bundle is referenced in that
  project's `TODO.md` as a later, more complete state, but was not
  inspected this session.
- This sets real expectations: getting RM12's welcome-screen text to render
  under Tequila is not expected to be a single missing DirectWrite method
  away from "done" — Wine's experience, with a far more complete DirectWrite/
  Direct2D than Tequila's, still needed substantial additional Direct2D
  layer/geometry work to get usably far.

Confirmed Tequila *does* implement `D2D1CreateFactory` and a real
`ID2D1RenderTarget`/text-format/text-layout path already (`crates/
tequila-runtime/src/behaviors/graphics.rs`'s `target_vtable`/`create_text_format`/
`draw_dwrite_text`/`render_text`, the last of which really rasterizes text
onto a surface using a real host font via `tequila_gdi::layout`) — this
exists and works for whatever already exercises it; RM12's welcome screen
just never reaches it, consistent with everything found so far.

Built on the previous step's crash finding with a fuller, more
self-consistent diagnostic `IDWriteFont`/`IDWriteFontFace`: real
`GetWeight`/`GetStretch`/`GetStyle`/`GetSimulations` constants (400/5/0/0 —
NORMAL for each), a working `CreateFontFace` (hands back `resource`, null-
output-pointer-safe), and `TryGetFontTable` honestly reporting "doesn't
exist" for any tag (not yet backed by real sfnt bytes from `host_font()`).
Combined with the already-known `font_collection_vtable[3] = get_one` and
`FindFamilyName` reporting "found":

- **The Scene-nil `TFormBorder.Styling` crash from the previous step no
  longer happens.** The run reaches further (49,596 trace events before
  the next failure, vs. ~41,687 before the Scene crash) — the fuller font
  implementation genuinely changes FireMonkey's path through startup, not
  just how far the DirectWrite calls themselves get.
- It hits a **different, new crash**, and this one is Tequila's own, not a
  guest exception RootsMagic failed to handle: `tequila: unhandled
  exception 0xc0000005 at 0x1808fdea9 (write to 0x0)`, with a full
  `EXCEPTION.FAULT.DETAIL` capture (`rax=0`, `rbp=0`, `rcx=2`,
  access=write, faulting address `0x0`). The crash routes through the
  same guest SEH-dispatch path as any guest exception (confirmed by a
  `MODULE.TLS.CALL base=0x180000000` event right after it during process
  teardown — `0x180000000` is this subsystem's own `base`), meaning
  `0x1808fdea9` is inside Tequila's own dynamically-generated D2D/DWrite
  stub code (`code: Vec<u8>` in `graphics.rs`), not RootsMagic.exe. The
  offset into that buffer (`0x8fdea9`, after subtracting `CODE_OFFSET`) is
  far too large to be any of this step's small additions — graphics_entry
  stubs accumulate for every dynamically-created D2D/DWrite object over the
  process's life, so this is almost certainly a **pre-existing Tequila bug
  in some other, already-shipped part of this subsystem**, newly reached
  because nothing got this far before.
- Could not identify which specific handler faults: there is currently no
  way to map a crashed `code` buffer offset back to the `graphics_entry`/
  `add_code_stub` call site that generated it. See `next_step.md`.

As with the two prior steps, nothing is kept — `git checkout` restored the
clean baseline, confirmed with a fresh crash-free run.

## Previous completed step: disassembled the TFormBorder.Styling crash down to a null field read

Continued directly from the previous step's repro (re-enabled the font
collection diagnostically, same as before, still reverted after). This
time captured the crash's full register/stack dump from Tequila's own
`EXCEPTION.FAULT.DETAIL` trace event (`rip`, `rcx`, the faulting
`address`, and 16 stack qwords), and used `objdump -d` on the real
`RootsMagic.exe` (`pei-x86-64` format, no special PE handling needed) to
walk the actual x86-64 call chain, resolving return addresses found on the
stack to their call sites across a full-binary disassembly (`objdump -d`
over the whole 46MB `.text`, ~10s, then `grep` for `call 0x<addr>` against
every known function address in the chain).

The chain, each link confirmed by address arithmetic against the real
bytes, not inferred:

- **`0x1407f8cf0`** (`exe+0x7F8CF0`) is the function that actually faults:
  `cmpb $0x0,0x18(%rcx)` at `+4` (`0x7F8CF4`, exactly the historically-
  reported crash address) reads `Self+0x18` with `rcx` (`Self`) `= 0`.
- Its caller, from the stack dump's return address (`rsp+0x28` at fault
  time `= 0x1407f8e50`), is **`0x1407f8e40`** (`exe+0x7F8E40`): a thin
  wrapper that just forwards its argument straight into `0x1407f8cf0`.
- `0x1407f8e40` has exactly 3 callers in the whole binary; one of them,
  **`0x140809262`** (inside function `exe+0x809250`), matches the next
  return address on the stack (`0x140809267`) exactly. That function is
  a two-line property-setter shape: `Self.<byte@0x348> := False;` then
  `call 0x1407f8e40(Self.<ptr@0x1d0>)` — **the null being dereferenced is
  a pointer field at offset `0x1D0` of the *outer* object, not a
  genuinely-absent border object**: `Self.<ptr@0x1D0>` is nil when this
  runs.
- `0x140809250` has exactly 1 caller, **`0x14080b45b`** (inside
  `exe+0x80b3e0`), matching the final stack return address
  (`0x14080b460` region). That caller's own code, just before reaching
  the crash call, loads two RIP-relative Delphi short-string constants
  and feeds each through what looks like a property/notification
  dispatch (`call 0x1401af760` returning an object, then a 4-arg virtual
  call through its vtable slot `0x30`). Extracted and decoded both
  strings directly from the PE's `.rdata` bytes (Delphi short-string
  format: length byte, then ASCII): **`"Scene"`** and **`"StyleLookup"`**
  — both real, standard FireMonkey `TFmxObject`/`TStyledControl`
  properties, not guessed.

Put together: this is FireMonkey's own style/scene-change notification
path (triggered once a real, found font family lets more of startup run),
reaching into a property setter that unconditionally dereferences a
pointer field — almost certainly the control's `Scene` reference — while
it is still nil, i.e. a control is being asked to restyle itself before
its `Scene` is assigned. This is a specific, named, disassembly-confirmed
target for the next session, not a vague "something crashes somewhere."

As before, nothing from this step is kept — `git checkout` restored the
clean baseline, confirmed by a fresh crash-free run (`tequila: execution
timed out after 20000 ms`, normal exit, no `EXCEPTION.FAULT` events) and a
clean `cargo build -p tequila-cli`.

## Previous completed step: diagnostic-only - reproduced the TFormBorder.Styling crash and found TryGetFontTable

No code is kept from this step (see below) — it is a diagnostic probe whose
findings correct and extend what `crates/tequila-runtime/src/behaviors/
graphics.rs`'s own comments and commit `6e8da69` claim, and should be read
before touching the DirectWrite/font code again.

That commit's message says the `TFormBorder.Styling` null-`Self`
`EAccessViolation` crash "never recurred once [the `AddMapping` infinite
loop] was fixed, confirming it was a downstream symptom of startup never
completing rather than an independent bug," and separately that
`IDWriteFontCollection::GetFontFamilyCount` reporting zero families (not
one, as an earlier iteration had it) is what's committed, because a real
family "crashed on a null/garbage pointer." Both statements describe the
same committed, crash-free state, but don't fully explain *why* it's
crash-free: this step re-enabled a non-empty font collection
(`font_collection_vtable[3] = get_one`, exactly undoing part of that
commit's diff) **with the `AddMapping` fix still in place**, and the exact
same crash reproduced immediately — a `RootsMagic.exe`-native "Exception
EAccessViolation" dialog, PE offset `0x7F8CF4`, reading address `0x18`,
identical to the one described as fixed. So the `AddMapping` fix did not
fix this crash; keeping the font collection empty is what's actually
preventing it, and still is, right now, on `master`. Screenshot evidence:
captured via `--dump-frame` (the surface shrank from 624x441 to 420x120 —
the crash dialog's own window).

It gets further than that, though. `IDWriteFontCollection::FindFamilyName`
is committed to always report "not found" — but with `logged_no_op`'s
existing de-duplication (one print per distinct vtable slot per process),
that call's true frequency was invisible: a temporary un-deduplicated
probe showed it's actually called **906 times** with specific family names
(`"Segoe UI"`, `"sans-serif"`, ...), not the one time the de-duplicated
log implied. Making it report "found" (since Tequila only has one family
to offer regardless of what's asked) cut that to 21 calls and unlocked a
burst of **new** vtable activity never seen in any prior capture,
including:

- `IDWriteFontFace::TryGetFontTable` (resource slot 12), requesting the
  `'gasp'` table (tag bytes decode to "gasp") by its real OpenType tag.
  This is raw sfnt-table access — Skia parsing a font itself from table
  bytes, not calling glyph-run/draw-text methods. The exact mechanism
  called "unidentified" by commit `6e8da69` appears to be this: give it
  real table bytes (`host_font()`'s already-loaded `ttf_parser::Face` can
  supply them) and Skia may do its own rasterization from there — untested,
  since the crash above cuts this off before finding out.
- `IDWriteFont::GetWeight`/`GetStretch`/`GetStyle` (resource slots 4/5/6),
  `GetSimulations` (slot 10), `GetGlyphCount`-shaped slot 9, and slot 22 —
  all plain getters, all currently `logged_no_op` (silently return 0).
- Two new `IDWriteFactory` slots, 23 and 25, not seen in any prior capture.

None of this — the re-enabled font collection, "found" `FindFamilyName`,
or a `IDWriteFont::CreateFontFace` (resource slot 13) implementation added
to let the chain reach an actual face object — is kept; it was reverted
(`git checkout`) back to the clean committed baseline once the crash
reproduced, specifically to avoid leaving the tree in a state the project's
own prior investigation already identified as broken. `cargo build -p
tequila-cli` and a plain timeout re-run confirm the revert restored the
crash-free baseline (0 `DWRITE-DEBUG` lines, normal `execution timed out`
exit, matching every other baseline capture this session).

The `TFormBorder.Styling` crash is the real blocker now, not a missing
DirectWrite method: nothing font-related can safely go further until
whatever that property setter reads at offset `0x18` from a null `Self` is
understood. See `next_step.md`.

## Previous completed step: SPI_GETNONCLIENTMETRICS filled in; still not enough for welcome-screen text

Followed the previous step's lead: `SystemParametersInfoW`
(`crates/tequila-runtime/src/behaviors/paint.rs`) fell through to its
generic `_ => vec![0]` case for `SPI_GETNONCLIENTMETRICS` (`0x29`), so a
caller got a zeroed `NONCLIENTMETRICSW` back — every embedded `LOGFONTW`
(caption/small-caption/menu/status/message) with an empty face name and
`lfHeight` 0, which is documented-nonsense a real caller reads as "no font
here" rather than anything to fall back to. Added `logfont_bytes` and
`non_client_metrics` helpers that build a real 504-byte (post-Vista,
`iPaddedBorderWidth`-including) `NONCLIENTMETRICSW` with Segoe UI at
sensible point sizes in every slot, matching ordinary Windows defaults, and
special-cased `0x29` ahead of the generic path to return it (truncated to
whatever `cbSize` the caller actually passed, same as the existing generic
path does for everything else).

This is a real, independently-correct fix — Windows never documents a
zeroed `NONCLIENTMETRICSW` as a valid answer — and it visibly changes
RootsMagic's behavior: traced before and after, the guest called
`SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ...)` **1429 times** against
the old zeroed stub and exactly **1 time** against the new one, strongly
suggesting some font-resolution fallback/retry cascade that used to fail
every time now succeeds on the first attempt.

It is not, however, sufficient on its own: the welcome-screen frame
captured with `--dump-frame` is byte-identical before and after (same
icons, same banner, still no text), and `CreateFontIndirectW` and every
other font-selection API are still called zero times anywhere in the
trace, exactly as before. Whatever gates this screen's text needs
something else besides a usable `NONCLIENTMETRICSW`.

Traced what immediately follows the (now single) `SPI_GETNONCLIENTMETRICS`
call: a `GetClientRect`/`SetPropW`/`SetWindowLongPtrW`/window-message
cascade, then — notably — two `FindResourceW` probes that miss (type
`0xa`/`RT_RCDATA`, returning `0x0`) before a third one that hits and loads
a large (~0x21c627 byte, ~2.2 MB) `RT_RCDATA` resource via
`LoadResource`/`LockResource`/`SizeofResource`. That size and resource type
is consistent with a bundled FireMonkey style resource (the vector
graphics/brushes/text-style definitions FireMonkey's control rendering
reads instead of calling GDI text APIs directly for themed controls) — a
materially different, more specific lead than "no font API is ever called"
was. No uxtheme.dll or dwmapi.dll theme-font calls exist anywhere in the
trace either, ruling out the classic `GetThemeSysFont` path as what's being
skipped.

Workspace regression check: `cargo test -p tequila-runtime --lib` and
`cargo test -p tequila-cli` show the same pre-existing baseline failures
documented previously (1 `tequila-runtime` guest-check failure, 7
`tequila-cli` `run` failures); none caused by this change. No new unit test
was added for `SPI_GETNONCLIENTMETRICS` specifically — like the WinHTTP
stub before it, `SystemParametersInfoW` has no dedicated test coverage yet
(not even pre-existing), and this was qualified through the traced
RootsMagic probe and the before/after call-count change instead.

## Previous completed step: RootsMagic startup latency re-qualified; headless frame capture added

Picked up the previous session's open question: whether RootsMagic 12's
~30-45 second unresponsive startup (noted after the update-check thread fix)
was legitimate guest work or a Tequila inefficiency. Re-ran the traced probe
and measured it precisely with the trace's own event timestamps instead of
eyeballing total run duration.

The `LoadLibraryW(L"d3d11.dll")` hypothesis does not hold: `D3D11CreateDevice`
is a static unresolved import in the exe's import table (visible in the
startup `IMPORT.BIND` event), and it is never actually invoked anywhere in
the traced run. It is irrelevant to the latency.

The real burst is a single call site that calls `LCMapStringW` roughly
213,000-225,000 times in one run (locale `0x409`, flags
`LCMAP_LINGUISTIC_CASING | LCMAP_LOWERCASE`), consistent with a large
in-app sort or comparison pass over on the order of 15,000 short strings
during startup (count varies run to run; cause of the strings themselves —
e.g. a place-name or similar lookup table — was not identified). The
handler itself is not the bottleneck: its code does only
O(string length) work with no pathological per-call cost, and its logged
duration averages ~6us/call (~1.37s total for the whole burst).

Measuring real wall-clock time directly from trace event timestamps (not
total CLI run duration) shows the actual unresponsive stretch — guest code
running with no message pump between calls — is **~7.6 real seconds**, not
30-45. The previous estimate conflated total run duration with freeze
duration: after the burst, the app reaches a completely ordinary idle loop
(`SetTimer(100ms)` + `WaitMessage`/`PeekMessageW`), and because this is a
live GUI app with no natural exit, the process keeps running — responsive
the whole time — until `--timeout-ms`'s own watchdog kills it. A longer
`--timeout-ms` therefore just means a longer idle sit, not a longer freeze;
an apparent non-completion at `--timeout-ms 120000` turned out to be exactly
this, not a hang (confirmed via `strace -f -c`: the process spends the vast
majority of wall time legitimately blocked on `futex`/`WaitMessage`, using
only ~15-20% of one core, matching normal idle pacing rather than a stuck or
CPU-bound state).

Added `tequila run --dump-frame DIR` (`crates/tequila-cli/src/run.rs`): on
exit (normal or `--timeout-ms` watchdog), writes every live headless
surface's last presented frame to `DIR/surface_<id>.ppm` (BGRA8 -> plain
PPM RGB, alpha dropped). There was previously no way to visually confirm a
headless run actually rendered content rather than a blank surface; this is
a permanent, reusable diagnostic, not RootsMagic-specific. Requires
constructing an explicit `Arc<HeadlessDisplay>` in `run()` instead of
relying on the registry's internal default, only when `--dump-frame` is
given with the (default) headless display; `--dump-frame` with
`--display linux` is a usage error.

Used it to capture RootsMagic's actual rendered welcome screen. The window
is **not** blank: a green title banner and two circular forward-arrow icons
render correctly against a white background (confirmed stable — identical
frame captured at both 20s and 35s, so this is the settled idle frame, not
a mid-render snapshot). But **no text renders anywhere** on the screen,
where real RootsMagic shows labelled choices (e.g. "Open a sample file",
"Create a new tree") next to those same arrow icons.

Traced which text/font subsystems the app actually touches before giving
up: `DWriteCreateFactory` is called once and never followed by any
`CreateTextFormat`/text-layout call; GDI+ sets up a string format
(trimming, alignment, measurable character ranges, typographic hint) and a
`Graphics` context but `GdipDrawString`/`GdipMeasureString` is never
called; and there is not one call anywhere in the trace to
`CreateFontIndirectW`, `EnumFontFamiliesExW`, or any other font-selection
API. Whatever decides this screen's text never reaches a font-selection or
text-measurement call at all — it branches away earlier, silently, rather
than crashing or visibly falling back. This is a real, narrow,
actionable target, unlike the latency question it replaces.

Also surfaced, incidentally, while running the full workspace suite with
`--no-fail-fast` (the previous session's spot checks did not use that flag
and so never reached it): `tequila-window`'s
`invalidating_a_parent_reaches_its_children_unless_it_clips_them` fails
on `master` with no changes from this session (verified via `git stash`),
so it predates this work and is unrelated to RootsMagic/fonts, but it was
not in the previously documented baseline. Flagging it here rather than
investigating it now, since it's out of scope for this campaign.

Workspace regression check: `cargo test --workspace --no-fail-fast` shows
the same 7 pre-existing `tequila-cli` `run` test failures, the same 1
pre-existing `tequila-runtime` guest-check failure (`first failed guest
check: 12`), and the newly-surfaced-but-pre-existing `tequila-window`
failure above, with and without this change (verified via `git stash`);
none are caused by this change. `cargo test -p tequila-cli` (74 passed, 7
pre-existing failures) was also run directly against the new
`--dump-frame` code path.

## Previous completed step: RootsMagic startup update-check thread fix

Ran the installed RootsMagic 12 (x64, PE32+) against Tequila headless with a
full trace to continue the RootsMagic qualification campaign (see commit
history `8aa5496`..`c3c3822`). The background startup "check for update"
thread called `winhttp.dll!WinHttpQueryDataAvailable`, which Tequila had
never registered; the unresolved import raised `STATUS_ENTRYPOINT_NOT_FOUND`
and killed that thread immediately after the stubbed update-check response
was received, before `WinHttpCloseHandle`/`ExitThread` could run cleanly.

Added `WinHttpQueryDataAvailable`, matching the existing WinHTTP stub's model
of an empty, successful HTTP response (`Content-Length: 0`): it writes zero
to the caller's byte-count output and returns success, the same contract
`WinHttpReadData` already uses for "successful end of the empty response."
Re-running the traced probe now shows zero unresolved imports; the update
thread sends its request, receives the response, queries available data (0
bytes), closes its three WinHTTP handles, and exits via `ExitThread`
normally.

Beyond that fix, the full startup trace has no unresolved imports, no
window-creation failures, and no guest exceptions. The main thread reaches
its idle message loop (`WaitMessage`/`PeekMessageW`/`DispatchMessageW`) with
an active `SetTimer`, and `DISPLAY.PRESENT`/`PAINT.BEGIN`/`PAINT.END` events
show frames are being produced. This is Tequila-side qualification only —
there is no Windows oracle run in this environment to compare against, and
the rendered content has not been visually inspected (no screenshot capture
was taken from the headless framebuffer in this pass).

One behavior is still unqualified and worth flagging for the next session:
from `Direct3DCreate9` succeeding, the app immediately also probes
`LoadLibraryW(L"d3d11.dll")`, which fails (Tequila implements no `d3d11.dll`
at all). Immediately after that failure the main thread enters a very large
(~140,000-call) burst of `CharLowerBuffW`/`LCMapStringW`/`MultiByteToWideChar`
calls at a single call site in the exe, taking on the order of 30-45 real
seconds to clear before the window becomes responsive. It does eventually
clear on its own without crashing or looping forever, so this was not
treated as a correctness bug in this pass, but a 30-45 second unresponsive
startup is a real usability problem. The call site, its relationship to the
missing `d3d11.dll`, and whether it is masking an actual Tequila
inefficiency (as opposed to legitimate one-time guest work) are unqualified
and are the natural next-step target.

Workspace regression check: `cargo test --workspace` shows the same 7
pre-existing `tequila-cli` `run` test failures and 1 pre-existing
`tequila-runtime` guest-check failure (`first failed guest check: 12`) with
and without this change (verified via `git stash`); none are caused by this
fix. No new tests were added for `WinHttpQueryDataAvailable`; the WinHTTP
module has no dedicated unit tests yet and was qualified only through the
traced RootsMagic probe, consistent with its existing "no host network is
used" stub model.

## Previous completed step: Custom filters and native WordPad workflow

Implemented `lpstrCustomFilter` for A/W common-file dialogs: the zero index
selects the custom entry, regular filter indices remain one-based, and the
selected pattern is copied back to the bounded custom buffer. A new independent
guest fixture covers custom and standard selections for both A and W calls.
Linux now uses an embedded GTK3 chooser helper so all filters are selectable
in one picker, with case-insensitive Windows-style `*`/`?` matching, active
filter index return, and GTK's save overwrite confirmation. If GTK3 Python
bindings are unavailable, the existing Zenity fallback maps `*.*` to `*`,
expands ASCII case variants, and broadens unusually long patterns with `?`.
That fallback may show extra names; neither backend establishes Windows
wildcard parity.

Requalified WordPad selected Open, edit, existing-file Save, and fresh-process
reopen through real Zenity in a private Xephyr display. Both WordPad processes
closed with exit code 0; the reopened frame showed the saved text. The bounded
trace had no unresolved imports, failed window creations, or guest exceptions.
This is Linux/Wine qualification, not a Windows-oracle observation.

The GTK chooser was opened from native WordPad in Xephyr; the single picker and
filter selector were visible. Filter switching and overwrite confirmation have
not been exercised end to end. Focused checks passed before the GTK helper
integration: custom filter guest (1), file-dialog guest regressions (3),
save-dialog extension/overwrite regressions (3), GTK fallback pattern mapping
(2), and `git diff --check`. Windows-oracle evidence and non-ASCII case parity
remain outstanding.

## Previous completed step: RichEdit and file-dialog requalification

Re-ran the scripted Wine WordPad open/edit/save/fresh-process-reopen probe
successfully (1 passed). Re-ran the file-dialog filter/index guest probe
(1 passed), selected-path checks (2 passed), and Save/Save As default-extension,
overwrite-confirmation and explicit-extension checks (3 passed). Zenity is
installed, but this session has no Xvfb, xdotool, or active graphical display,
so native picker interaction cannot be repeated here. There is no Windows
oracle available in this environment; these results are Tequila/Wine
qualification, not Windows observations.

The remaining next-step work is interactive native WordPad/Zenity
open/edit/save/reopen and Windows-oracle RichEdit evidence. File-filter
changes within the picker, custom filters, Windows wildcard/case behavior and
native overwrite confirmation remain explicitly unqualified.

## Previous completed step: RichEdit CP1252 and headless WordPad qualification

RTF import decodes raw/hex CP1252 bytes, honors scoped ANSI code-page
declarations and skips Unicode fallback bytes. Explicit Latin-1 is supported;
other code pages retain the legacy byte mapping and remain unqualified.

The independent round-trip guest now checks imported paragraph properties,
mixed CP1252/Unicode text, supported formatting after edit/save/reopen, and
separation of default character formatting from existing runs. WordPad's
post-save default-font update exposed an incorrect all-text mutation; default
formats now have their own state and preserve the saved document's dirty flag
and retained RTF. Unchanged supported format requests preserve state too.

The installed Wine WordPad executable passed the opt-in headless scripted
cancel/open/edit/save/fresh-process-reopen/normal-close session with bold,
centered indented text, tabs, smart quotes, Greek alpha and euro. Native
Zenity/Xvfb and Windows-oracle qualification remain outstanding. Xvfb and
xdotool are unavailable in this environment.

Recovery validation (2026-10-17): the full workspace suite passed again
(480 tests passed, one opt-in test ignored). The opt-in WordPad probe also
passed separately using the workspace build. Formatting and diff checks passed.
Logs: `/tmp/tequila-recovery-tests.log` and
`/tmp/tequila-recovery-wordpad.log`. Xvfb and xdotool remain unavailable.
