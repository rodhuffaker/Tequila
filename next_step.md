# Next step: find Tequila's own crash past the (now-avoided) Scene-nil bug

Status update (see `last_completed_step.md` for the full trail): the
Scene-nil `TFormBorder.Styling` crash from two steps ago **no longer
happens** once `IDWriteFont`/`IDWriteFontFace` answer more completely —
real `GetWeight`/`GetStretch`/`GetStyle`/`GetSimulations` constants, a
working `CreateFontFace`, and an honest `TryGetFontTable`, on top of the
already-known non-empty, always-"found" font collection. So the original
question ("why is Scene nil") turned out to resolve itself once FireMonkey
got further through a more complete-looking DirectWrite — don't re-open
that specific investigation unless this new crash, once fixed, leads back
to it.

**The new blocker is a Tequila-side bug, not a guest one.** With the fuller
font chain above, RootsMagic runs much further (49,596 trace events vs.
~41,687 before) and then Tequila itself crashes:
`tequila: unhandled exception 0xc0000005 at 0x1808fdea9 (write to 0x0)`,
rax=0, rbp=0, rcx=2, a write to address 0. This is inside Tequila's own
dynamically-generated Direct2D/DirectWrite stub code
(`code: Vec<u8>` in `crates/tequila-runtime/src/behaviors/graphics.rs`,
built by `graphics_entry`/`add_code_stub`), not RootsMagic.exe — confirmed
by a `MODULE.TLS.CALL base=0x180000000` trace event right after it during
teardown, `0x180000000` being this subsystem's own `base`. The offset into
that buffer (`0x8fdea9`) is far larger than anything this step's handful of
additions could have generated, so this is very likely a **pre-existing
bug in an already-shipped part of this subsystem**, just never reached
before now.

Reproduce (diagnostic only — revert before committing anything else, same
as the previous two steps):

In `crates/tequila-runtime/src/behaviors/graphics.rs`:
1. `font_collection_vtable[3] = get_one;` (non-empty collection).
2. `find_family_name`'s `exists_ptr` write: `1u32` instead of `0u32`
   ("found").
3. `resource_vtable[4]/[5]/[6]/[10]` — raw stubs returning constants 400,
   5, 0, 0 (`IDWriteFont::GetWeight`/`GetStretch`/`GetStyle`/
   `GetSimulations`), same `add_code_stub(&mut code, base, vec![0xb8, ..,
   0xc3])` pattern as `get_one`.
4. `resource_vtable[13]` — a `graphics_entry` closure for
   `CreateFontFace`: write `resource` to the output pointer at
   `call.u64(1)` **only if it's non-zero** (an unchecked
   `output_object_stub(1, resource, 0)` here was tried first and is itself
   a dead end — see below).
5. `resource_vtable[12]` — a `graphics_entry` closure for
   `TryGetFontTable`: write `0u32` (FALSE) to the `exists` pointer at
   `call.u64(5)` if non-zero, return 0.

Then run with `--trace` and check the tail of the trace file for
`EXCEPTION.FAULT.DETAIL` and the `unhandled exception` line on stderr.
**Revert afterward** (`git checkout -- crates/tequila-runtime/src/behaviors/graphics.rs`).

What's needed to make this tractable, before re-attempting the font chain:

- **A way to map a crashed `code` buffer offset back to its source call
  site.** Right now there is none — `add_code_stub`/`graphics_entry` just
  append bytes with no label. Even a simple side-table (offset range ->
  `&'static str` name, populated at each call site) would turn "crash at
  `base+0x8fdea9`" into "crash in `<named slot>`," which is the single
  biggest thing slowing this down. Consider adding it to `add_code_stub`
  and `graphics_entry` directly (both already take `code: &mut Vec<u8>`
  and a `base`, so recording `(base + CODE_OFFSET + code.len(), name)` at
  each call is cheap) and logging it in the `unhandled()` crash path in
  `crates/tequila-runtime/src/behaviors/seh.rs` (~line 552) alongside the
  existing address.
- Once the faulting slot is known, note confirmed dead ends already found
  this session: an **unchecked** `output_object_stub(arg_index, object, 0)`
  for `CreateFontFace` is not itself the crash (tested, reverted
  separately, same crash persisted) — but it's still worth keeping the
  null-checked `graphics_entry` version instead when this lands for real,
  since `output_object_stub` writes `[rdx]=rax` unconditionally and at
  least one caller somewhere in this codebase is already known to pass a
  null output pointer to *some* D2D/DWrite method (that's how the original
  `FindFamilyName` comment justified checking `exists_ptr != 0` before
  writing it).

Background reading before touching this subsystem further: `/home/rodney/
rootsmagic-wine-test/` (not part of this repo) is an independent, extensive
prior investigation into RootsMagic 11 under Wine with real `dwrite`/`d2d1`,
summarized in `last_completed_step.md`. It confirms Direct2D is RootsMagic's
real canvas/text backend (not just DirectWrite font-matching), and that
even Wine's much more complete Direct2D needed substantial additional
layer/geometry/clip-stack work to get RootsMagic usably far — this is
realistically a multi-step subsystem, not a single missing method.

To disassemble around a guest crash and trace the call chain (`objdump`
handles this PE32+ binary natively — `file format pei-x86-64`, no
conversion needed; image base is `0x140000000`, so `RVA + 0x140000000 =
absolute address`, and `absolute - 0x140000000 = RVA`, which maps to a
file offset via `tequila inspect`'s section table, e.g. `.text` is
`rva=0x1000 raw_off=0x400`):

```
objdump -d --start-address=0x1407f8c00 --stop-address=0x1407f8e00 \
  /tmp/tequila-rootsmagic/app/RootsMagic.exe
```

To find callers of a given address across the whole binary (fast, ~10s for
the full 46MB `.text`; `objdump` resolves call targets to absolute
addresses in its output, so a plain `grep` finds every call site):

```
objdump -d /tmp/tequila-rootsmagic/app/RootsMagic.exe > /tmp/tequila-rootsmagic/rm_full_disasm.txt
grep -n "call   0x<target_address>\b" /tmp/tequila-rootsmagic/rm_full_disasm.txt
```

Tequila's own `EXCEPTION.FAULT.DETAIL` trace event (visible with `--trace`)
carries the full register state and a 16-qword stack dump at the moment of
a guest crash — `rsp` plus the stack array lets you read off real return
addresses without a debugger (return address for a function entered via
`call` sits at `[rsp_at_entry + locals_size]`, e.g. a function's
`sub $0x28,%rsp` prologue puts it at `stack[(0x28)/8] = stack[5]`).

Still true and worth implementing once the crash above is fixed (TryGetFontTable
is not yet backed by real data — see `last_completed_step.md`): confirmed-live
evidence this session is that Skia requests the `'gasp'` table by its real
OpenType tag via `IDWriteFontFace::TryGetFontTable`, so once this subsystem
is stable again, backing it with real sfnt bytes from `host_font()`
(`ttf_parser::Face`) is likely necessary for Skia to actually rasterize
glyphs, not just avoid crashing.

No qualification has been done yet for opening an actual `.rmtree`
database, entering data, or any Delphi FireMonkey grid/report interaction
— text on this one startup screen is still the narrow target before moving
on to those.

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
